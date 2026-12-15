//! Offline local OCR model registry & supply-chain integrity validator (`REQ-OCR-001`, `ADR-005`).
//!
//! Resolves local `.onnx` detector/recognizer models + character dictionaries from manifest
//! descriptors, verifies Tier 1–3 permissive licensing (`Apache-2.0`, `MIT`, `BSD-*`) and
//! streaming SHA-256 digests before loading models into `docintel-ai::OrtRuntime`.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use docintel_ai::{tier_distance_score, ModelTierPref, VerifiedModelRef};
use docintel_types::{DocIntelError, DocIntelResult, ResourceLimits};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Functional role of an ONNX artifact inside an OCR model bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcrModelRole {
    /// Text region detection network (e.g., PaddleOCR DBNet).
    TextDetection,
    /// Line/crop character sequence recognizer (e.g., SVTR / CRNN CTC).
    TextRecognition,
    /// Optional 0°/180° orientation classifier.
    AngleClassifier,
    /// Document layout region detector (`4.4`).
    LayoutAnalysis,
    /// Table structure & cell recognizer (`4.5`).
    TableRecognition,
    /// Formula / LaTeX recognizer (`4.6`).
    MathRecognition,
}

/// Verified descriptor for one local OCR model artifact on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrModelArtifact {
    /// Artifact role (`TextDetection`, `TextRecognition`, etc.).
    pub role: OcrModelRole,
    /// Unique logical model identifier (`"ppocr-v4-det"`).
    pub model_id: String,
    /// Semantic version (`"4.0.0"`).
    pub version: String,
    /// SPDX license expression; must satisfy Tier 1–3 permissive license policy (`Apache-2.0`, `MIT`, etc.).
    pub license: String,
    /// Hex-encoded lowercase/uppercase SHA-256 checksum of the `.onnx` file.
    pub onnx_sha256: String,
    /// Relative path inside the bundle root to the `.onnx` graph file.
    pub onnx_rel_path: String,
    /// Optional relative path to a line-delimited UTF-8 character dictionary (`ocr_rec`).
    pub charset_rel_path: Option<String>,
    /// Optional hex-encoded SHA-256 digest of the character dictionary file.
    pub charset_sha256: Option<String>,
    /// Supported language / script identifiers (`["en", "latin"]`).
    pub languages: Vec<String>,
    /// Intended device footprint tier (`tiny`, `standard`, `accurate`).
    pub model_tier: Option<String>,
}

/// Serializable local OCR pack manifest (`manifest.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrModelManifest {
    /// Manifest format version (`1`).
    pub schema_version: u32,
    /// Language pack / bundle ID (`"ppocr-v4-en"`).
    pub pack_id: String,
    /// Registered model artifacts belonging to this pack.
    pub artifacts: Vec<OcrModelArtifact>,
}

impl OcrModelManifest {
    /// Parses an [`OcrModelManifest`] from a local JSON file (`manifest.json`).
    pub fn from_json_file(path: &Path) -> DocIntelResult<Self> {
        let raw = fs::read_to_string(path).map_err(|err| DocIntelError::ModelUnavailable {
            model_id: format!("manifest:{} ({})", path.display(), err.kind()),
        })?;
        let parsed: Self = serde_json::from_str(&raw).map_err(|err| {
            DocIntelError::invalid_input(
                "INVALID_OCR_MANIFEST",
                format!("malformed OCR model manifest JSON: {err}"),
            )
        })?;
        if parsed.schema_version != 1 {
            return Err(DocIntelError::invalid_input(
                "UNSUPPORTED_MANIFEST_VERSION",
                format!("expected schema_version 1, got {}", parsed.schema_version),
            ));
        }
        if parsed.pack_id.trim().is_empty() || parsed.artifacts.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_OCR_MANIFEST",
                "OCR manifest pack_id and artifacts must be non-empty",
            ));
        }
        Ok(parsed)
    }
}

/// Verified, path-resolved detector + recognizer pair ready to bind into `OrtRuntime`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedOcrModelPair {
    /// Source pack identifier.
    pub pack_id: String,
    /// Verified text detection ONNX model ref.
    pub detector: VerifiedModelRef,
    /// Verified text recognition ONNX model ref.
    pub recognizer: VerifiedModelRef,
    /// Verified optional orientation classifier ONNX model ref.
    pub classifier: Option<VerifiedModelRef>,
    /// Verified optional formula/LaTeX ONNX model ref (`4.6`).
    pub math_recognizer: Option<VerifiedModelRef>,
    /// Line-delimited recognition vocabulary (`index 0` reserved cleanly for CTC blank when configured).
    pub charset: Vec<String>,
    /// Optional token vocabulary for [`ResolvedOcrModelPair::math_recognizer`].
    pub math_charset: Vec<String>,
}

impl ResolvedOcrModelPair {
    /// Returns `true` when the recognition dictionary has at least one token entry (`1.1.1`).
    pub fn has_non_empty_charset(&self) -> bool {
        !self.charset.is_empty()
    }
}

/// Thread-safe offline registry mapping pack IDs to verified local OCR bundles (`0` network calls).
#[derive(Debug, Default)]
pub struct LocalOcrModelRegistry {
    bundles: Mutex<HashMap<String, (PathBuf, OcrModelManifest)>>,
}

impl LocalOcrModelRegistry {
    /// Creates an empty local OCR model registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a local bundle directory by validating its `manifest.json` (or `ocr_manifest.json`) offline.
    pub fn register_bundle_dir(&self, bundle_dir: &Path) -> DocIntelResult<String> {
        let primary = bundle_dir.join("manifest.json");
        let manifest_path = if primary.is_file() {
            primary
        } else {
            let secondary = bundle_dir.join("ocr_manifest.json");
            if secondary.is_file() {
                secondary
            } else {
                primary
            }
        };
        let manifest = OcrModelManifest::from_json_file(&manifest_path)?;
        let pack_id = manifest.pack_id.clone();
        self.register_manifest(bundle_dir, manifest)?;
        Ok(pack_id)
    }

    /// Registers an in-memory [`OcrModelManifest`] rooted at `bundle_dir`, validating paths and licenses.
    pub fn register_manifest(
        &self,
        bundle_dir: &Path,
        manifest: OcrModelManifest,
    ) -> DocIntelResult<()> {
        if !bundle_dir.is_dir() {
            return Err(DocIntelError::invalid_input(
                "INVALID_BUNDLE_DIR",
                "OCR bundle root directory does not exist",
            ));
        }
        if manifest.pack_id.trim().is_empty() || manifest.artifacts.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_OCR_MANIFEST",
                "pack_id and artifacts must not be empty",
            ));
        }
        for art in &manifest.artifacts {
            validate_ocr_license(&art.model_id, &art.license)?;
            ResourceLimits::validate_safe_relative_path(&art.onnx_rel_path)?;
            if let Some(ref rel_dict) = art.charset_rel_path {
                ResourceLimits::validate_safe_relative_path(rel_dict)?;
            }
        }

        let pack_id = manifest.pack_id.clone();
        let mut guard = self
            .bundles
            .lock()
            .map_err(|_| DocIntelError::EngineFailure {
                subsystem: "ocr".to_string(),
                code: "REGISTRY_LOCK_POISONED".to_string(),
                detail: "OCR registry lock poisoned".to_string(),
            })?;
        guard.insert(pack_id, (bundle_dir.to_path_buf(), manifest));
        Ok(())
    }

    /// Lists currently registered offline pack IDs.
    pub fn list_packs(&self) -> Vec<String> {
        self.bundles
            .lock()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Resolves `pack_id`, enforces permissive license policy, checks file bounds, and verifies
    /// SHA-256 checksums for detector, recognizer, optional classifier, and charset files.
    pub fn resolve_and_verify_pack(
        &self,
        pack_id: &str,
        preferred_languages: &[String],
    ) -> DocIntelResult<ResolvedOcrModelPair> {
        self.resolve_and_verify_pack_with_tier(pack_id, preferred_languages, None)
    }

    /// Resolves `pack_id` while preferring detector/recognizer variants matching `preferred_tier`
    /// (`Tiny` / `Standard` / `Accurate`) when multiple footprint tiers exist inside one bundle.
    pub fn resolve_and_verify_pack_with_tier(
        &self,
        pack_id: &str,
        preferred_languages: &[String],
        preferred_tier: Option<ModelTierPref>,
    ) -> DocIntelResult<ResolvedOcrModelPair> {
        let (bundle_dir, manifest) = {
            let guard = self
                .bundles
                .lock()
                .map_err(|_| DocIntelError::EngineFailure {
                    subsystem: "ocr".to_string(),
                    code: "REGISTRY_LOCK_POISONED".to_string(),
                    detail: "OCR registry lock poisoned".to_string(),
                })?;
            guard
                .get(pack_id)
                .cloned()
                .ok_or_else(|| DocIntelError::ModelUnavailable {
                    model_id: pack_id.to_string(),
                })?
        };

        let det_art =
            select_detector_artifact(&manifest.artifacts, preferred_tier).ok_or_else(|| {
                DocIntelError::ModelUnavailable {
                    model_id: format!("{pack_id}:TextDetection"),
                }
            })?;

        let rec_art = select_recognizer_artifact_with_tier(
            &manifest.artifacts,
            preferred_languages,
            preferred_tier,
        )
        .ok_or_else(|| DocIntelError::ModelUnavailable {
            model_id: format!("{pack_id}:TextRecognition"),
        })?;

        let det_ref = verify_artifact_onnx(&bundle_dir, det_art)?;
        let rec_ref = verify_artifact_onnx(&bundle_dir, rec_art)?;
        let cls_ref = match manifest
            .artifacts
            .iter()
            .find(|a| a.role == OcrModelRole::AngleClassifier)
        {
            Some(cls_art) => Some(verify_artifact_onnx(&bundle_dir, cls_art)?),
            None => None,
        };
        let (math_ref, math_charset) = match manifest
            .artifacts
            .iter()
            .find(|a| a.role == OcrModelRole::MathRecognition)
        {
            Some(math_art) => (
                Some(verify_artifact_onnx(&bundle_dir, math_art)?),
                load_and_verify_charset(&bundle_dir, math_art)?,
            ),
            None => (None, Vec::new()),
        };

        let charset = load_and_verify_charset(&bundle_dir, rec_art)?;

        Ok(ResolvedOcrModelPair {
            pack_id: manifest.pack_id,
            detector: det_ref,
            recognizer: rec_ref,
            classifier: cls_ref,
            math_recognizer: math_ref,
            charset,
            math_charset,
        })
    }

    /// Selects the highest-priority registered bundle matching `preferred_languages`, normalizing
    /// regional subtags (`en-US` -> `en`, `zh-Hans` -> `zh`) and falling back cleanly when a single
    /// multilingual pack is installed.
    pub fn resolve_pack_for_languages(
        &self,
        preferred_languages: &[String],
    ) -> DocIntelResult<ResolvedOcrModelPair> {
        self.resolve_pack_for_languages_with_tier(preferred_languages, None)
    }

    /// Selects the highest-priority registered bundle matching `preferred_languages` and
    /// `preferred_tier` (`Tiny` on Tier A / low RAM, `Standard` on Tier B, `Accurate` on Tier C)
    /// (`REQ-AI-004`).
    pub fn resolve_pack_for_languages_with_tier(
        &self,
        preferred_languages: &[String],
        preferred_tier: Option<ModelTierPref>,
    ) -> DocIntelResult<ResolvedOcrModelPair> {
        let candidates: Vec<(String, OcrModelManifest)> = {
            let guard = self
                .bundles
                .lock()
                .map_err(|_| DocIntelError::EngineFailure {
                    subsystem: "ocr".to_string(),
                    code: "REGISTRY_LOCK_POISONED".to_string(),
                    detail: "OCR registry lock poisoned".to_string(),
                })?;
            guard
                .iter()
                .map(|(id, (_, m))| (id.clone(), m.clone()))
                .collect()
        };

        if candidates.is_empty() {
            return Err(DocIntelError::ModelUnavailable {
                model_id: preferred_languages.join(","),
            });
        }

        let norm_targets: Vec<String> = preferred_languages
            .iter()
            .filter_map(|t| {
                let norm = t
                    .trim()
                    .to_ascii_lowercase()
                    .split(['-', '_'])
                    .next()
                    .map(str::to_string);
                norm.filter(|s| !s.is_empty())
            })
            .collect();

        // 1. Exact recognizer language tag matches scored by adaptive footprint tier proximity.
        let mut exact_matches: Vec<(&str, &OcrModelManifest)> = Vec::new();
        for target in &norm_targets {
            for (pack_id, m) in &candidates {
                let has_lang = m.artifacts.iter().any(|a| {
                    a.role == OcrModelRole::TextRecognition
                        && a.languages
                            .iter()
                            .any(|l| l.trim().to_ascii_lowercase() == *target)
                });
                if has_lang && !exact_matches.iter().any(|(id, _)| *id == pack_id.as_str()) {
                    exact_matches.push((pack_id.as_str(), m));
                }
            }
        }
        if !exact_matches.is_empty() {
            let chosen_pack_id = if let Some(target_tier) = preferred_tier {
                exact_matches
                    .iter()
                    .min_by_key(|(pack_id, m)| {
                        let best_rec_score = m
                            .artifacts
                            .iter()
                            .filter(|a| a.role == OcrModelRole::TextRecognition)
                            .map(|a| {
                                tier_distance_score(
                                    parse_model_tier(a.model_tier.as_deref()),
                                    target_tier,
                                )
                            })
                            .min()
                            .unwrap_or(10);
                        (best_rec_score, *pack_id)
                    })
                    .map(|(id, _)| *id)
            } else {
                Some(exact_matches[0].0)
            };
            if let Some(pack_id) = chosen_pack_id {
                return self.resolve_and_verify_pack_with_tier(
                    pack_id,
                    preferred_languages,
                    preferred_tier,
                );
            }
        }

        // 2. Canonical script family pack match (e.g., `hi`/`mr` -> `ppocr-v4-devanagari`).
        let script_pack =
            crate::languages::primary_script_for_languages(preferred_languages).default_pack_id();
        if let Some((pack_id, _)) = candidates.iter().find(|(id, _)| id == script_pack) {
            return self.resolve_and_verify_pack_with_tier(
                pack_id,
                preferred_languages,
                preferred_tier,
            );
        }

        // 3. Explicit multilingual pack or first available bundle if caller requested generic `"en"`.
        if let Some((pack_id, _)) = candidates.iter().find(|(id, _)| id == "ppocr-v4-multi") {
            return self.resolve_and_verify_pack_with_tier(
                pack_id,
                preferred_languages,
                preferred_tier,
            );
        }

        Err(DocIntelError::ModelUnavailable {
            model_id: format!("ocr_lang_pack:{}", preferred_languages.join("+")),
        })
    }
}

/// Validates model SPDX expression against the Tier 1–3 license policy (`0.1.3`).
///
/// Rejects `GPL`, `AGPL`, `LGPL`, `SSPL`, `CC-BY-NC`, `CC-BY-ND`, `CC-BY-SA`, or missing licenses.
pub fn validate_ocr_license(model_id: &str, license: &str) -> DocIntelResult<()> {
    let norm = license.trim().to_ascii_uppercase();
    if norm.is_empty() {
        return Err(DocIntelError::ModelIntegrityFailed {
            model_id: model_id.to_string(),
            reason: "missing model SPDX license metadata".to_string(),
        });
    }
    for forbidden in [
        "AGPL",
        "GPL",
        "SSPL",
        "BY-NC",
        "NC-SA",
        "BY-ND",
        "PROPRIETARY",
    ] {
        if norm.contains(forbidden) {
            return Err(DocIntelError::ModelIntegrityFailed {
                model_id: model_id.to_string(),
                reason: format!("disallowed model license '{license}'"),
            });
        }
    }
    let allowed = ["APACHE-2.0", "MIT", "BSD-2-CLAUSE", "BSD-3-CLAUSE", "ISC"];
    if allowed.iter().any(|ok| norm.contains(ok)) {
        return Ok(());
    }
    Err(DocIntelError::ModelIntegrityFailed {
        model_id: model_id.to_string(),
        reason: format!("unapproved license '{license}' outside Tier 1 permissive policy"),
    })
}

/// Computes lowercase hex SHA-256 of `path` using streaming 64 KB reads and checks against `expected_hex`.
pub fn verify_file_sha256(
    model_id: &str,
    path: &Path,
    expected_hex: &str,
) -> DocIntelResult<String> {
    let mut file = File::open(path).map_err(|_| DocIntelError::ModelUnavailable {
        model_id: model_id.to_string(),
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|_| DocIntelError::ModelIntegrityFailed {
                model_id: model_id.to_string(),
                reason: "failed streaming model bytes for SHA-256 check".to_string(),
            })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual_hex = hex::encode(hasher.finalize());
    let expected_norm = expected_hex.trim().to_ascii_lowercase();
    if expected_norm.len() != 64 || !expected_norm.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(DocIntelError::ModelIntegrityFailed {
            model_id: model_id.to_string(),
            reason: "manifest SHA-256 digest is not a 64-character hex string".to_string(),
        });
    }
    if actual_hex != expected_norm {
        return Err(DocIntelError::ModelIntegrityFailed {
            model_id: model_id.to_string(),
            reason: format!(
                "SHA-256 checksum mismatch (expected {}, got {})",
                &expected_norm[..12],
                &actual_hex[..12]
            ),
        });
    }
    Ok(actual_hex)
}

/// Computes lowercase hex SHA-256 of an in-memory buffer (utility for manifests & verification tests).
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Parses an optional manifest model tier string (`"tiny"`, `"standard"`, `"accurate"`).
pub fn parse_model_tier(raw: Option<&str>) -> Option<ModelTierPref> {
    raw.and_then(|t| match t.trim().to_ascii_lowercase().as_str() {
        "tiny" => Some(ModelTierPref::Tiny),
        "standard" => Some(ModelTierPref::Standard),
        "accurate" => Some(ModelTierPref::Accurate),
        _ => None,
    })
}

fn select_detector_artifact(
    artifacts: &[OcrModelArtifact],
    preferred_tier: Option<ModelTierPref>,
) -> Option<&OcrModelArtifact> {
    let dets: Vec<&OcrModelArtifact> = artifacts
        .iter()
        .filter(|a| a.role == OcrModelRole::TextDetection)
        .collect();
    if let Some(target_tier) = preferred_tier {
        dets.into_iter().min_by_key(|a| {
            tier_distance_score(parse_model_tier(a.model_tier.as_deref()), target_tier)
        })
    } else {
        dets.into_iter().next()
    }
}

fn select_recognizer_artifact_with_tier<'a>(
    artifacts: &'a [OcrModelArtifact],
    preferred_languages: &[String],
    preferred_tier: Option<ModelTierPref>,
) -> Option<&'a OcrModelArtifact> {
    let recs: Vec<&OcrModelArtifact> = artifacts
        .iter()
        .filter(|a| a.role == OcrModelRole::TextRecognition)
        .collect();
    if recs.is_empty() {
        return None;
    }

    let mut matching: Vec<&OcrModelArtifact> = Vec::new();
    for lang in preferred_languages {
        let target = lang.trim().to_ascii_lowercase();
        for a in &recs {
            if a.languages.iter().any(|l| l.to_ascii_lowercase() == target)
                && !matching
                    .iter()
                    .any(|existing| existing.model_id == a.model_id)
            {
                matching.push(*a);
            }
        }
    }

    let pool = if matching.is_empty() { recs } else { matching };
    if let Some(target_tier) = preferred_tier {
        pool.into_iter().min_by_key(|a| {
            tier_distance_score(parse_model_tier(a.model_tier.as_deref()), target_tier)
        })
    } else {
        pool.into_iter().next()
    }
}

fn verify_artifact_onnx(
    bundle_dir: &Path,
    art: &OcrModelArtifact,
) -> DocIntelResult<VerifiedModelRef> {
    validate_ocr_license(&art.model_id, &art.license)?;
    ResourceLimits::validate_safe_relative_path(&art.onnx_rel_path)?;
    let full_path = bundle_dir.join(&art.onnx_rel_path);
    let verified_hex = verify_file_sha256(&art.model_id, &full_path, &art.onnx_sha256)?;

    let model_tier = parse_model_tier(art.model_tier.as_deref());

    Ok(VerifiedModelRef {
        model_id: art.model_id.clone(),
        version: art.version.clone(),
        model_path: full_path,
        expected_sha256: Some(verified_hex),
        model_tier,
    })
}

fn load_and_verify_charset(
    bundle_dir: &Path,
    art: &OcrModelArtifact,
) -> DocIntelResult<Vec<String>> {
    let Some(ref rel_dict) = art.charset_rel_path else {
        return Ok(Vec::new());
    };
    ResourceLimits::validate_safe_relative_path(rel_dict)?;
    let dict_path = bundle_dir.join(rel_dict);
    if let Some(ref expected) = art.charset_sha256 {
        verify_file_sha256(&art.model_id, &dict_path, expected)?;
    }
    let content = fs::read_to_string(&dict_path).map_err(|_| DocIntelError::ModelUnavailable {
        model_id: format!("{}:charset", art.model_id),
    })?;
    let mut chars = Vec::new();
    for line in content.lines() {
        chars.push(line.trim_end_matches('\r').to_string());
    }
    if chars.is_empty() {
        return Err(DocIntelError::ModelIntegrityFailed {
            model_id: art.model_id.clone(),
            reason: "OCR character dictionary is empty".to_string(),
        });
    }
    Ok(chars)
}

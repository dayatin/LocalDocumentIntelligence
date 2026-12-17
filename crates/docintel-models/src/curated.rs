//! Binary-pinned open Apache-2.0 starter OCR model manifests verified by SHA-256 and byte length
//! (`REQ-AI-005`, `REQ-AI-006`).
//!
//! Each starter pack references immutable upstream Apache-2.0 PaddleOCR ONNX artifacts and
//! official PaddleOCR dictionaries hosted over HTTPS with exact expected SHA-256 digests and byte
//! sizes compiled into the binary so opt-in downloads cannot suffer unhosted manifest 404s or
//! unverified file substitution.

use std::path::PathBuf;

use crate::types::{
    validate_permissive_license, ModelFileEntry, ModelPackageKind, ModelPackageManifest,
    ModelPackageTier,
};

/// Checkpoint architecture hint inferred for offline-installed `LayoutOrTable` ONNX bundles (`12.1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutModelArchitectureHint {
    /// PaddleOCR `PP-DocLayout` / `PP-PicoDet` model expecting `"image"` `[1, 3, 800, 800]` and `[N, 6]` output.
    PpDocLayout,
    /// `DocLayout-YOLO` / YOLOv10 anchor-free layout detector expecting `"images"` `[1, 3, 1024, 1024]`.
    DocLayoutYolo,
    /// Custom user-imported Apache-2.0 / MIT layout ONNX checkpoint.
    Custom,
}

/// Resolved local layout ONNX artifact descriptor returned by [`discover_installed_layout_model_spec`] (`12.1.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledLayoutModelSpec {
    /// Registered package identifier in [`crate::LocalModelCatalog`].
    pub package_id: String,
    /// Installed package semantic version.
    pub version: String,
    /// Verified permissive SPDX license identifier (`Apache-2.0`, `MIT`, etc.).
    pub license: String,
    /// Verified local path to the ONNX model graph.
    pub onnx_path: PathBuf,
    /// Optional path to `labels.txt` / `layout_labels.txt` inside the package directory.
    pub labels_path: Option<PathBuf>,
    /// Ordered class label names parsed from `labels.txt` when present.
    pub class_labels: Vec<String>,
    /// Detected layout model architecture hint.
    pub architecture: LayoutModelArchitectureHint,
    /// Expected network input width.
    pub input_width: u32,
    /// Expected network input height.
    pub input_height: u32,
    /// Expected primary ONNX input tensor name.
    pub input_name: String,
}

/// Static metadata and binary-pinned manifest descriptor for a curated starter model pack.
#[derive(Debug, Clone)]
pub struct CuratedStarterPackSpec {
    /// Safe unique package identifier (`ppocr-v4-en-standard`, etc.).
    pub package_id: &'static str,
    /// Human-readable display title shown in the Models screen.
    pub display_name: &'static str,
    /// Short summary explaining footprint and supported scripts.
    pub description: &'static str,
    /// Package semantic version.
    pub version: &'static str,
    /// Package functional kind.
    pub kind: ModelPackageKind,
    /// Recommended hardware tier.
    pub tier: ModelPackageTier,
    /// Permissive SPDX license (`Apache-2.0`).
    pub license: &'static str,
    /// Supported BCP-47 languages / script tags.
    pub languages: &'static [&'static str],
    /// Approximate download footprint in MiB.
    pub estimated_size_mb: u32,
    /// Canonical HTTPS identifier URL displayed in UI and matched by `resolve_curated_pack_manifest`.
    pub manifest_url: &'static str,
    /// Manifest entries with verified HTTPS URLs, byte sizes, and SHA-256 checksums.
    pub files: &'static [CuratedFilePin],
}

/// Binary-pinned upstream model artifact specification.
#[derive(Debug, Clone, Copy)]
pub struct CuratedFilePin {
    /// Target filename stored inside the installed package directory (`det.onnx`, `rec.onnx`, etc.).
    pub relative_path: &'static str,
    /// Exact lowercase SHA-256 hex digest verified after download.
    pub sha256: &'static str,
    /// Exact expected byte length.
    pub size_bytes: u64,
    /// Verified upstream HTTPS download URL (`Apache-2.0`).
    pub download_url: &'static str,
}

const PIN_CLS_MOBILE_V2: CuratedFilePin = CuratedFilePin {
    relative_path: "cls.onnx",
    sha256: "e47acedf663230f8863ff1ab0e64dd2d82b838fceb5957146dab185a89d6215c",
    size_bytes: 585_532,
    download_url:
        "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv1/ch_ppocr_mobile_v2.0_cls_infer.onnx",
};

const PIN_EN_DICT: CuratedFilePin = CuratedFilePin {
    relative_path: "dict.txt",
    sha256: "5662df9d2d03f0e8ca0d3b0649d6acbab904b6a14b3d3521463c71c37c668ce3",
    size_bytes: 190,
    download_url:
        "https://raw.githubusercontent.com/PaddlePaddle/PaddleOCR/main/ppocr/utils/en_dict.txt",
};

const PIN_MULTI_KEYS_V1: CuratedFilePin = CuratedFilePin {
    relative_path: "dict.txt",
    sha256: "a1c84d9bdb9ab29043c58896224d32941783eb821629618416dcb08f12886492",
    size_bytes: 26_250,
    download_url:
        "https://raw.githubusercontent.com/PaddlePaddle/PaddleOCR/main/ppocr/utils/ppocr_keys_v1.txt",
};

const PIN_PPOCR_V3_DET: CuratedFilePin = CuratedFilePin {
    relative_path: "det.onnx",
    sha256: "3439588c030faea393a54515f51e983d8e155b19a2e8aba7891934c1cf0de526",
    size_bytes: 2_432_880,
    download_url:
        "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv3/ch_PP-OCRv3_det_infer.onnx",
};

const PIN_PPOCR_V4_DET: CuratedFilePin = CuratedFilePin {
    relative_path: "det.onnx",
    sha256: "d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9",
    size_bytes: 4_745_517,
    download_url:
        "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_det_infer.onnx",
};

const PIN_EN_PPOCR_V4_REC: CuratedFilePin = CuratedFilePin {
    relative_path: "rec.onnx",
    sha256: "5ca59a096cf493d5fd5044b9ccc1bdea9229fbcf656bd76040ff80a00201ee16",
    size_bytes: 7_656_802,
    download_url:
        "https://huggingface.co/breezedeus/cnocr-ppocr-en_PP-OCRv4/resolve/main/en_PP-OCRv4_rec_infer.onnx",
};

const PIN_EN_PPOCR_V3_REC: CuratedFilePin = CuratedFilePin {
    relative_path: "rec.onnx",
    sha256: "ef7abd8bd3629ae57ea2c28b425c1bd258a871b93fd2fe7c433946ade9b5d9ea",
    size_bytes: 8_967_018,
    download_url:
        "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv3/en_PP-OCRv3_rec_infer.onnx",
};

const PIN_MULTI_PPOCR_V4_REC: CuratedFilePin = CuratedFilePin {
    relative_path: "rec.onnx",
    sha256: "48fc40f24f6d2a207a2b1091d3437eb3cc3eb6b676dc3ef9c37384005483683b",
    size_bytes: 10_857_958,
    download_url:
        "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_rec_infer.onnx",
};

static TINY_EN_FILES: &[CuratedFilePin] = &[
    PIN_PPOCR_V3_DET,
    PIN_EN_PPOCR_V4_REC,
    PIN_CLS_MOBILE_V2,
    PIN_EN_DICT,
];

static STANDARD_EN_FILES: &[CuratedFilePin] = &[
    PIN_PPOCR_V4_DET,
    PIN_EN_PPOCR_V4_REC,
    PIN_CLS_MOBILE_V2,
    PIN_EN_DICT,
];

static MULTI_ACCURATE_FILES: &[CuratedFilePin] = &[
    PIN_PPOCR_V4_DET,
    PIN_MULTI_PPOCR_V4_REC,
    PIN_CLS_MOBILE_V2,
    PIN_MULTI_KEYS_V1,
];

static LEGACY_V3_EN_FILES: &[CuratedFilePin] = &[
    PIN_PPOCR_V3_DET,
    PIN_EN_PPOCR_V3_REC,
    PIN_CLS_MOBILE_V2,
    PIN_EN_DICT,
];

static CURATED_SPECS: &[CuratedStarterPackSpec] = &[
    CuratedStarterPackSpec {
        package_id: "ppocr-v4-en-tiny",
        display_name: "PaddleOCR v3/v4 English (Compact)",
        description:
            "Lightweight English/Latin detector (PP-OCRv3) + PP-OCRv4 recognizer + angle classifier optimized for low-RAM and mobile devices.",
        version: "4.0.0",
        kind: ModelPackageKind::OcrBundle,
        tier: ModelPackageTier::Tiny,
        license: "Apache-2.0",
        languages: &["en", "latin"],
        estimated_size_mb: 10,
        manifest_url:
            "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv3/ch_PP-OCRv3_det_infer.onnx#docintel-pack=ppocr-v4-en-tiny",
        files: TINY_EN_FILES,
    },
    CuratedStarterPackSpec {
        package_id: "ppocr-v4-en-standard",
        display_name: "PaddleOCR v4 English (Balanced)",
        description:
            "Full PP-OCRv4 DBNet detector + English SVTR recognizer + orientation classifier (Apache-2.0 ONNX, verified SHA-256).",
        version: "4.0.0",
        kind: ModelPackageKind::OcrBundle,
        tier: ModelPackageTier::Standard,
        license: "Apache-2.0",
        languages: &["en", "latin"],
        estimated_size_mb: 12,
        manifest_url:
            "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_det_infer.onnx#docintel-pack=ppocr-v4-en-standard",
        files: STANDARD_EN_FILES,
    },
    CuratedStarterPackSpec {
        package_id: "ppocr-v4-multi-accurate",
        display_name: "PaddleOCR v4 Multilingual Script Pack",
        description:
            "Multilingual PP-OCRv4 recognition weights covering Latin and CJK scripts (6,623-character vocabulary) with angle classification.",
        version: "4.0.0",
        kind: ModelPackageKind::OcrBundle,
        tier: ModelPackageTier::Accurate,
        license: "Apache-2.0",
        languages: &["en", "zh", "ja", "ko", "latin"],
        estimated_size_mb: 15,
        manifest_url:
            "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_rec_infer.onnx#docintel-pack=ppocr-v4-multi-accurate",
        files: MULTI_ACCURATE_FILES,
    },
    CuratedStarterPackSpec {
        package_id: "ppocr-v3-en-compact",
        display_name: "PaddleOCR v3 English (Legacy Alt)",
        description:
            "Alternate PP-OCRv3 English detector + recognizer bundle for compatibility on older hardware.",
        version: "3.0.0",
        kind: ModelPackageKind::OcrBundle,
        tier: ModelPackageTier::Tiny,
        license: "Apache-2.0",
        languages: &["en", "latin"],
        estimated_size_mb: 11,
        manifest_url:
            "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv3/en_PP-OCRv3_rec_infer.onnx#docintel-pack=ppocr-v3-en-compact",
        files: LEGACY_V3_EN_FILES,
    },
];

/// Returns all built-in SHA-256-pinned open Apache-2.0 starter packs (zero network calls).
#[must_use]
pub fn curated_starter_pack_specs() -> &'static [CuratedStarterPackSpec] {
    CURATED_SPECS
}

/// Converts a [`CuratedStarterPackSpec`] into a complete [`ModelPackageManifest`].
#[must_use]
pub fn spec_to_manifest(spec: &CuratedStarterPackSpec) -> ModelPackageManifest {
    ModelPackageManifest {
        schema_version: 1,
        package_id: spec.package_id.to_string(),
        version: spec.version.to_string(),
        kind: spec.kind,
        tier: spec.tier,
        license: spec.license.to_string(),
        languages: spec.languages.iter().map(|s| (*s).to_string()).collect(),
        files: spec
            .files
            .iter()
            .map(|f| ModelFileEntry {
                relative_path: f.relative_path.to_string(),
                sha256: f.sha256.to_string(),
                size_bytes: f.size_bytes,
                download_url: Some(f.download_url.to_string()),
            })
            .collect(),
        signer_key_id: None,
        signature_hex: None,
    }
}

/// Resolves either a curated `manifest_url` (current or legacy `#pack` / `models-v1` template) or
/// a curated `package_id` to its binary-pinned [`ModelPackageManifest`].
#[must_use]
pub fn resolve_curated_pack_manifest(url_or_id: &str) -> Option<ModelPackageManifest> {
    let trimmed = url_or_id.trim();
    if let Some(spec) = CURATED_SPECS.iter().find(|s| {
        s.manifest_url == trimmed
            || s.package_id == trimmed
            || trimmed.ends_with(&format!("/{}", s.package_id))
            || trimmed.contains(&format!("/models-v1/{}/", s.package_id))
            || trimmed.contains(&format!("#docintel-pack={}", s.package_id))
    }) {
        return Some(spec_to_manifest(spec));
    }
    None
}

/// Discovers a verified permissive `LayoutOrTable` ONNX bundle (`PP-DocLayout`, `DocLayout-YOLO`,
/// or `PP-PicoDet`) installed in `catalog` along with input geometry and optional `labels.txt` (`12.1.1`).
#[must_use]
pub fn discover_installed_layout_model_spec(
    catalog: &crate::LocalModelCatalog,
) -> Option<InstalledLayoutModelSpec> {
    let packages = catalog.list_installed().ok()?;
    for pkg in packages {
        if pkg.kind != ModelPackageKind::LayoutOrTable {
            continue;
        }
        if validate_permissive_license(&pkg.package_id, &pkg.license).is_err() {
            continue;
        }
        let pkg_dir = &pkg.install_dir;
        if !pkg_dir.is_dir() {
            continue;
        }
        let mut found_onnx: Option<PathBuf> = None;
        for name in [
            "pp_doclayout.onnx",
            "pp_doclayout_l.onnx",
            "doclayout_yolo.onnx",
            "pp_picodet_layout.onnx",
            "layout.onnx",
            "model.onnx",
        ] {
            let cand = pkg_dir.join(name);
            if cand.is_file() {
                found_onnx = Some(cand);
                break;
            }
        }
        if found_onnx.is_none() {
            if let Ok(entries) = std::fs::read_dir(pkg_dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_file()
                        && p.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("onnx"))
                    {
                        found_onnx = Some(p);
                        break;
                    }
                }
            }
        }
        let Some(onnx_path) = found_onnx else {
            continue;
        };

        let mut labels_path = None;
        let mut class_labels = Vec::new();
        for lname in ["labels.txt", "layout_labels.txt", "classes.txt"] {
            let lp = pkg_dir.join(lname);
            if lp.is_file() {
                if let Ok(raw) = std::fs::read_to_string(&lp) {
                    class_labels = raw
                        .lines()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect();
                    labels_path = Some(lp);
                    break;
                }
            }
        }

        let lower_id = pkg.package_id.to_ascii_lowercase();
        let lower_file = onnx_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let (architecture, input_width, input_height, input_name) =
            if lower_id.contains("yolo") || lower_file.contains("yolo") {
                (
                    LayoutModelArchitectureHint::DocLayoutYolo,
                    1024,
                    1024,
                    "images".to_string(),
                )
            } else if lower_id.contains("doclayout")
                || lower_id.contains("picodet")
                || lower_file.contains("doclayout")
                || lower_file.contains("picodet")
            {
                (
                    LayoutModelArchitectureHint::PpDocLayout,
                    800,
                    800,
                    "image".to_string(),
                )
            } else {
                (
                    LayoutModelArchitectureHint::Custom,
                    800,
                    800,
                    "image".to_string(),
                )
            };

        return Some(InstalledLayoutModelSpec {
            package_id: pkg.package_id,
            version: pkg.version,
            license: pkg.license,
            onnx_path,
            labels_path,
            class_labels,
            architecture,
            input_width,
            input_height,
            input_name,
        });
    }
    None
}

/// Discovers an installed Apache-2.0 / permissive `LayoutOrTable` ONNX model artifact (e.g.,
/// `PP-DocLayout` / `DocLayout-YOLO` imported offline into `LocalModelCatalog`) returning its path (`6.1.1`).
#[must_use]
pub fn discover_installed_layout_model_onnx(catalog: &crate::LocalModelCatalog) -> Option<PathBuf> {
    discover_installed_layout_model_spec(catalog).map(|s| s.onnx_path)
}

/// Complete inventory of verified permissive local specialized AI models currently installed
/// in [`crate::LocalModelCatalog`] (`OCR`, `PP-DocLayout`/`DocLayout-YOLO`, table structure
/// `SLANet`/`PP-Structure`, and document unwarping `UVDoc`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstalledSpecializedModelInventory {
    /// Number of verified OCR bundle packages installed.
    pub ocr_bundle_count: usize,
    /// Optional verified document layout ONNX detector (`PP-DocLayout` / `DocLayout-YOLO`).
    pub layout_model: Option<InstalledLayoutModelSpec>,
    /// Optional verified table structure ONNX model (`slanet.onnx` / `table_structure.onnx`).
    pub table_structure_onnx: Option<PathBuf>,
    /// Optional verified page unwarping ONNX model (`uvdoc.onnx` / `unwarp.onnx`).
    pub unwarp_onnx: Option<PathBuf>,
}

/// Scans `catalog` for all verified permissive (`Apache-2.0`/`MIT`) specialized local ONNX models
/// without performing any network activity.
#[must_use]
pub fn discover_installed_specialized_models(
    catalog: &crate::LocalModelCatalog,
) -> InstalledSpecializedModelInventory {
    let mut inv = InstalledSpecializedModelInventory {
        layout_model: discover_installed_layout_model_spec(catalog),
        ..InstalledSpecializedModelInventory::default()
    };
    let Ok(packages) = catalog.list_installed() else {
        return inv;
    };
    for pkg in packages {
        if validate_permissive_license(&pkg.package_id, &pkg.license).is_err()
            || !pkg.install_dir.is_dir()
        {
            continue;
        }
        if pkg.kind == ModelPackageKind::OcrBundle {
            inv.ocr_bundle_count = inv.ocr_bundle_count.saturating_add(1);
            continue;
        }
        for name in [
            "slanet.onnx",
            "slanet_plus.onnx",
            "pp_structure_table.onnx",
            "table_structure.onnx",
        ] {
            let cand = pkg.install_dir.join(name);
            if inv.table_structure_onnx.is_none() && cand.is_file() {
                inv.table_structure_onnx = Some(cand);
            }
        }
        for name in ["uvdoc.onnx", "doc_unwarp.onnx", "unwarp.onnx"] {
            let cand = pkg.install_dir.join(name);
            if inv.unwarp_onnx.is_none() && cand.is_file() {
                inv.unwarp_onnx = Some(cand);
            }
        }
    }
    inv
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curated_starter_pack_specs_have_valid_pinned_manifests() {
        let specs = curated_starter_pack_specs();
        assert!(specs.len() >= 4);
        for spec in specs {
            let manifest = spec_to_manifest(spec);
            assert!(
                manifest.validate(true, 1024 * 1024 * 1024).is_ok(),
                "invalid curated manifest for {}",
                spec.package_id
            );
            assert_eq!(
                resolve_curated_pack_manifest(spec.manifest_url).as_ref(),
                Some(&manifest)
            );
        }
    }

    #[test]
    fn discovers_offline_installed_layout_model_spec_with_labels_12_1_1(
    ) -> docintel_types::DocIntelResult<()> {
        let dir =
            tempfile::TempDir::new().map_err(|_| docintel_types::DocIntelError::IoFailure {
                code: "TEMP_DIR".to_string(),
            })?;
        let catalog = crate::LocalModelCatalog::open(dir.path())?;
        assert!(discover_installed_layout_model_spec(&catalog).is_none());

        let src_dir = dir.path().join("src_yolo");
        std::fs::create_dir_all(&src_dir).map_err(|_| {
            docintel_types::DocIntelError::IoFailure {
                code: "MK_SRC".to_string(),
            }
        })?;
        let onnx_bytes = b"fake-offline-onnx-bytes-for-catalog-discovery-test";
        std::fs::write(src_dir.join("doclayout_yolo.onnx"), onnx_bytes).map_err(|_| {
            docintel_types::DocIntelError::IoFailure {
                code: "WR_ONNX".to_string(),
            }
        })?;
        let labels_bytes = b"plain_text\ndoc_title\ndiagram\nchart\nsignature\n";
        std::fs::write(src_dir.join("labels.txt"), labels_bytes).map_err(|_| {
            docintel_types::DocIntelError::IoFailure {
                code: "WR_LBL".to_string(),
            }
        })?;

        let manifest = crate::ModelPackageManifest {
            schema_version: 1,
            package_id: "doclayout-yolo-docstructbench".to_string(),
            version: "1.0.0".to_string(),
            kind: crate::ModelPackageKind::LayoutOrTable,
            tier: crate::ModelPackageTier::Standard,
            license: "MIT".to_string(),
            languages: vec!["en".to_string()],
            files: vec![
                crate::ModelFileEntry {
                    relative_path: "doclayout_yolo.onnx".to_string(),
                    sha256: crate::sha256_bytes(onnx_bytes),
                    size_bytes: onnx_bytes.len() as u64,
                    download_url: None,
                },
                crate::ModelFileEntry {
                    relative_path: "labels.txt".to_string(),
                    sha256: crate::sha256_bytes(labels_bytes),
                    size_bytes: labels_bytes.len() as u64,
                    download_url: None,
                },
            ],
            signer_key_id: None,
            signature_hex: None,
        };
        let manifest_path = src_dir.join("manifest.json");
        let mjson = serde_json::to_string_pretty(&manifest).map_err(|_| {
            docintel_types::DocIntelError::EngineFailure {
                subsystem: "models".to_string(),
                code: "SER".to_string(),
                detail: "failed manifest serialization".to_string(),
            }
        })?;
        std::fs::write(&manifest_path, mjson).map_err(|_| {
            docintel_types::DocIntelError::IoFailure {
                code: "WR_MAN".to_string(),
            }
        })?;

        catalog.set_signature_enforcement(crate::SignatureEnforcement::OptionalUnsignedLocal)?;
        catalog.import_offline_bundle_dir(&src_dir, &docintel_types::CancelToken::new())?;
        let spec = discover_installed_layout_model_spec(&catalog)
            .ok_or_else(|| docintel_types::DocIntelError::invalid_input("TEST", "expected spec"))?;
        assert_eq!(
            spec.architecture,
            LayoutModelArchitectureHint::DocLayoutYolo
        );
        assert_eq!(spec.input_width, 1024);
        assert_eq!(spec.input_name, "images");
        assert_eq!(spec.class_labels.len(), 5);
        assert_eq!(
            discover_installed_layout_model_onnx(&catalog),
            Some(spec.onnx_path)
        );
        Ok(())
    }
}

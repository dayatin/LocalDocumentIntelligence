//! Binary-pinned open Apache-2.0 starter OCR model manifests verified by SHA-256 and byte length
//! (`REQ-AI-005`, `REQ-AI-006`).
//!
//! Each starter pack references immutable upstream Apache-2.0 PaddleOCR ONNX artifacts and
//! official PaddleOCR dictionaries hosted over HTTPS with exact expected SHA-256 digests and byte
//! sizes compiled into the binary so opt-in downloads cannot suffer unhosted manifest 404s or
//! unverified file substitution.

use crate::types::{ModelFileEntry, ModelPackageKind, ModelPackageManifest, ModelPackageTier};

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

/// Discovers an installed Apache-2.0 / permissive `LayoutOrTable` ONNX model artifact (e.g.,
/// `PP-DocLayout` / `PP-PicoDet` imported offline into `LocalModelCatalog`) returning its path (`6.1.1`).
#[must_use]
pub fn discover_installed_layout_model_onnx(
    catalog: &crate::LocalModelCatalog,
) -> Option<std::path::PathBuf> {
    let packages = catalog.list_installed().ok()?;
    for pkg in packages {
        if pkg.kind != ModelPackageKind::LayoutOrTable {
            continue;
        }
        let pkg_dir = &pkg.install_dir;
        if !pkg_dir.is_dir() {
            continue;
        }
        for name in ["layout.onnx", "pp_doclayout.onnx", "model.onnx"] {
            let cand = pkg_dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
        if let Ok(entries) = std::fs::read_dir(pkg_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("onnx"))
                {
                    return Some(p);
                }
            }
        }
    }
    None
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
}

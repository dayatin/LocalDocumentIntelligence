//! Local model package catalog, 100% offline import (`OfflineLocalFile`), staging promotion,
//! and local integrity verification (`REQ-AI-005`).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use docintel_types::{CancelToken, DocIntelError, DocIntelResult, ResourceLimits};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::types::{
    compute_package_digest, sha256_file_streaming, unix_epoch_secs, validate_permissive_license,
    validate_safe_segment, validate_sha256_hex, write_atomic_file, InstallSource,
    InstalledModelRecord, ModelFileEntry, ModelPackageManifest, OfflineSingleFileSpec,
};

const CATALOG_SCHEMA_VERSION: u32 = 1;
/// Default safety cap per offline imported model artifact (`1 GiB`).
pub const DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedCatalog {
    schema_version: u32,
    packages: BTreeMap<String, InstalledModelRecord>,
}

impl Default for PersistedCatalog {
    fn default() -> Self {
        Self {
            schema_version: CATALOG_SCHEMA_VERSION,
            packages: BTreeMap::new(),
        }
    }
}

/// Thread-safe, zero-network local model & language-pack catalog persisted inside `root_dir`.
pub struct LocalModelCatalog {
    root_dir: PathBuf,
    catalog_path: PathBuf,
    staging_root: PathBuf,
    packages_root: PathBuf,
    packages: Mutex<BTreeMap<String, InstalledModelRecord>>,
}

impl LocalModelCatalog {
    /// Opens or initializes an app-private local model catalog inside `root_dir`.
    pub fn open(root_dir: &Path) -> DocIntelResult<Self> {
        let staging_root = root_dir.join("staging");
        let packages_root = root_dir.join("packages");
        fs::create_dir_all(&staging_root).map_err(|_| DocIntelError::IoFailure {
            code: "CATALOG_MKDIR_STAGING".to_string(),
        })?;
        fs::create_dir_all(&packages_root).map_err(|_| DocIntelError::IoFailure {
            code: "CATALOG_MKDIR_PACKAGES".to_string(),
        })?;

        let catalog_path = root_dir.join("catalog.json");
        let packages = if catalog_path.is_file() {
            let raw = fs::read_to_string(&catalog_path).map_err(|_| DocIntelError::IoFailure {
                code: "CATALOG_READ_FAILED".to_string(),
            })?;
            let parsed: PersistedCatalog =
                serde_json::from_str(&raw).map_err(|err| DocIntelError::StorageFailure {
                    code: "CATALOG_CORRUPT".to_string(),
                    detail: format!("failed to parse local model catalog JSON: {err}"),
                })?;
            if parsed.schema_version != CATALOG_SCHEMA_VERSION {
                return Err(DocIntelError::StorageFailure {
                    code: "CATALOG_VERSION_MISMATCH".to_string(),
                    detail: format!("unsupported catalog version {}", parsed.schema_version),
                });
            }
            parsed.packages
        } else {
            BTreeMap::new()
        };

        Ok(Self {
            root_dir: root_dir.to_path_buf(),
            catalog_path,
            staging_root,
            packages_root,
            packages: Mutex::new(packages),
        })
    }

    /// Returns the catalog root directory.
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// Returns the persistent staging root used by staged offline imports & resumable downloads.
    pub fn staging_root(&self) -> &Path {
        &self.staging_root
    }

    /// Lists all installed local packages sorted by `package_id`.
    pub fn list_installed(&self) -> DocIntelResult<Vec<InstalledModelRecord>> {
        let guard = self.lock_packages()?;
        Ok(guard.values().cloned().collect())
    }

    /// Returns the installed record for `package_id` if present.
    pub fn get_installed(&self, package_id: &str) -> DocIntelResult<Option<InstalledModelRecord>> {
        let guard = self.lock_packages()?;
        Ok(guard.get(package_id).cloned())
    }

    /// Imports an offline bundle directory (`manifest.json` + declared artifacts) with 0 network calls.
    pub fn import_offline_bundle_dir(
        &self,
        source_dir: &Path,
        cancel: &CancelToken,
    ) -> DocIntelResult<InstalledModelRecord> {
        cancel.check("offline_bundle_import_start")?;
        if !source_dir.is_dir() {
            return Err(DocIntelError::invalid_input(
                "INVALID_OFFLINE_BUNDLE_DIR",
                "offline bundle directory does not exist",
            ));
        }

        let manifest = ModelPackageManifest::from_json_file(&source_dir.join("manifest.json"))?;
        manifest.validate(false, DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES)?;

        let staging_dir =
            TempDir::new_in(&self.staging_root).map_err(|_| DocIntelError::IoFailure {
                code: "STAGING_TMPDIR_FAILED".to_string(),
            })?;

        for entry in &manifest.files {
            cancel.check("offline_bundle_copy_file")?;
            let src_file = source_dir.join(&entry.relative_path);
            let dst_file = staging_dir.path().join(&entry.relative_path);
            copy_streaming_checked(
                &manifest.package_id,
                &src_file,
                &dst_file,
                entry.size_bytes,
                &entry.sha256,
            )?;
        }

        self.install_from_staged_dir(
            &manifest,
            staging_dir.path(),
            InstallSource::OfflineLocalFile,
            cancel,
        )
    }

    /// Imports a standalone local file (e.g. a user-picked `.onnx` weight file) 100% offline.
    pub fn import_offline_file(
        &self,
        spec: &OfflineSingleFileSpec,
        source_file: &Path,
        cancel: &CancelToken,
    ) -> DocIntelResult<InstalledModelRecord> {
        cancel.check("offline_file_import_start")?;
        validate_safe_segment("package_id", &spec.package_id)?;
        validate_safe_segment("version", &spec.version)?;
        validate_permissive_license(&spec.package_id, &spec.license)?;
        ResourceLimits::validate_safe_relative_path(&spec.target_relative_path)?;
        let expected_sha = validate_sha256_hex(&spec.package_id, &spec.expected_sha256)?;

        let meta = fs::metadata(source_file).map_err(|_| DocIntelError::ModelUnavailable {
            model_id: spec.package_id.clone(),
        })?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(DocIntelError::invalid_input(
                "EMPTY_OFFLINE_MODEL_FILE",
                "selected offline model file must be a non-empty regular file",
            ));
        }
        if meta.len() > DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES {
            return Err(DocIntelError::limit_exceeded(
                "max_model_artifact_bytes",
                meta.len(),
                DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES,
            ));
        }

        let manifest = ModelPackageManifest {
            schema_version: 1,
            package_id: spec.package_id.clone(),
            version: spec.version.clone(),
            kind: spec.kind,
            tier: spec.tier,
            license: spec.license.clone(),
            languages: spec.languages.clone(),
            files: vec![ModelFileEntry {
                relative_path: spec.target_relative_path.clone(),
                sha256: expected_sha,
                size_bytes: meta.len(),
                download_url: None,
            }],
            signature_hex: None,
        };
        manifest.validate(false, DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES)?;

        let staging_dir =
            TempDir::new_in(&self.staging_root).map_err(|_| DocIntelError::IoFailure {
                code: "STAGING_TMPDIR_FAILED".to_string(),
            })?;
        let dst_file = staging_dir.path().join(&spec.target_relative_path);
        copy_streaming_checked(
            &manifest.package_id,
            source_file,
            &dst_file,
            meta.len(),
            &manifest.files[0].sha256,
        )?;

        self.install_from_staged_dir(
            &manifest,
            staging_dir.path(),
            InstallSource::OfflineLocalFile,
            cancel,
        )
    }

    /// Re-verifies SHA-256 digests and exact byte counts across all staged files, atomically
    /// promotes the staged directory into `<root>/packages/<package_id>/<version>/`, writes an
    /// authoritative `manifest.json`, and updates `catalog.json` atomically.
    pub fn install_from_staged_dir(
        &self,
        manifest: &ModelPackageManifest,
        staged_dir: &Path,
        source: InstallSource,
        cancel: &CancelToken,
    ) -> DocIntelResult<InstalledModelRecord> {
        cancel.check("model_stage_verify")?;
        manifest.validate(false, DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES)?;

        let mut total_bytes: u64 = 0;
        for entry in &manifest.files {
            cancel.check("model_stage_verify_file")?;
            let staged_file = staged_dir.join(&entry.relative_path);
            let actual_bytes = sha256_file_streaming(
                &manifest.package_id,
                &staged_file,
                &entry.sha256,
                DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES,
            )?;
            if actual_bytes != entry.size_bytes {
                return Err(DocIntelError::ModelIntegrityFailed {
                    model_id: manifest.package_id.clone(),
                    reason: format!(
                        "size mismatch for {} (expected {}, got {})",
                        entry.relative_path, entry.size_bytes, actual_bytes
                    ),
                });
            }
            total_bytes = total_bytes.saturating_add(actual_bytes);
        }

        let pkg_parent = self.packages_root.join(&manifest.package_id);
        fs::create_dir_all(&pkg_parent).map_err(|_| DocIntelError::IoFailure {
            code: "PKG_MKDIR_FAILED".to_string(),
        })?;
        let install_dir = pkg_parent.join(&manifest.version);

        // Write normalized manifest alongside staged artifacts before promotion.
        let manifest_bytes =
            serde_json::to_vec_pretty(manifest).map_err(|err| DocIntelError::EngineFailure {
                subsystem: "models".to_string(),
                code: "MANIFEST_SERIALIZE_FAILED".to_string(),
                detail: err.to_string(),
            })?;
        write_atomic_file(&staged_dir.join("manifest.json"), &manifest_bytes)?;

        // Promote verified staging files into an adjacent clean version directory and swap.
        let promote_tmp = pkg_parent.join(format!(".promote_{}", manifest.version));
        if promote_tmp.exists() {
            let _ = fs::remove_dir_all(&promote_tmp);
        }
        copy_dir_files(staged_dir, &promote_tmp, manifest)?;

        if install_dir.exists() {
            fs::remove_dir_all(&install_dir).map_err(|_| DocIntelError::IoFailure {
                code: "PKG_REPLACE_RM_FAILED".to_string(),
            })?;
        }
        fs::rename(&promote_tmp, &install_dir).map_err(|_| {
            let _ = fs::remove_dir_all(&promote_tmp);
            DocIntelError::IoFailure {
                code: "PKG_PROMOTE_RENAME_FAILED".to_string(),
            }
        })?;

        let record = InstalledModelRecord {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            kind: manifest.kind,
            tier: manifest.tier,
            license: manifest.license.clone(),
            languages: manifest.languages.clone(),
            install_dir,
            source,
            total_bytes,
            verified_sha256: compute_package_digest(manifest),
            installed_at_epoch_secs: unix_epoch_secs(),
            files: manifest.files.clone(),
        };

        {
            let mut guard = self.lock_packages()?;
            guard.insert(manifest.package_id.clone(), record.clone());
            self.persist_catalog_locked(&guard)?;
        }

        Ok(record)
    }

    /// Re-verifies every installed file for `package_id` on disk against its expected SHA-256 and size.
    pub fn verify_installed(
        &self,
        package_id: &str,
        cancel: &CancelToken,
    ) -> DocIntelResult<InstalledModelRecord> {
        cancel.check("verify_installed_start")?;
        let record =
            self.get_installed(package_id)?
                .ok_or_else(|| DocIntelError::ModelUnavailable {
                    model_id: package_id.to_string(),
                })?;

        for entry in &record.files {
            cancel.check("verify_installed_file")?;
            let path = record.install_dir.join(&entry.relative_path);
            let actual = sha256_file_streaming(
                &record.package_id,
                &path,
                &entry.sha256,
                DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES,
            )?;
            if actual != entry.size_bytes {
                return Err(DocIntelError::ModelIntegrityFailed {
                    model_id: record.package_id.clone(),
                    reason: format!("installed size mismatch on {}", entry.relative_path),
                });
            }
        }
        Ok(record)
    }

    /// Uninstalls `package_id` from the local catalog and deletes its local files.
    pub fn remove_installed(&self, package_id: &str) -> DocIntelResult<()> {
        let mut guard = self.lock_packages()?;
        let removed = guard
            .remove(package_id)
            .ok_or_else(|| DocIntelError::ModelUnavailable {
                model_id: package_id.to_string(),
            })?;
        self.persist_catalog_locked(&guard)?;
        drop(guard);

        if removed.install_dir.exists() {
            fs::remove_dir_all(&removed.install_dir).map_err(|_| DocIntelError::IoFailure {
                code: "PKG_REMOVE_FAILED".to_string(),
            })?;
        }
        Ok(())
    }

    fn lock_packages(
        &self,
    ) -> DocIntelResult<std::sync::MutexGuard<'_, BTreeMap<String, InstalledModelRecord>>> {
        self.packages
            .lock()
            .map_err(|_| DocIntelError::EngineFailure {
                subsystem: "models".to_string(),
                code: "MODEL_CATALOG_LOCK_POISONED".to_string(),
                detail: "local model catalog mutex poisoned".to_string(),
            })
    }

    fn persist_catalog_locked(
        &self,
        packages: &BTreeMap<String, InstalledModelRecord>,
    ) -> DocIntelResult<()> {
        let persisted = PersistedCatalog {
            schema_version: CATALOG_SCHEMA_VERSION,
            packages: packages.clone(),
        };
        let bytes =
            serde_json::to_vec_pretty(&persisted).map_err(|err| DocIntelError::EngineFailure {
                subsystem: "models".to_string(),
                code: "CATALOG_SERIALIZE_FAILED".to_string(),
                detail: err.to_string(),
            })?;
        write_atomic_file(&self.catalog_path, &bytes)
    }
}

fn copy_streaming_checked(
    package_id: &str,
    src: &Path,
    dst: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
) -> DocIntelResult<()> {
    if !src.is_file() {
        return Err(DocIntelError::ModelUnavailable {
            model_id: package_id.to_string(),
        });
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|_| DocIntelError::IoFailure {
            code: "STAGING_MKDIR_FAILED".to_string(),
        })?;
    }

    let mut reader = File::open(src).map_err(|_| DocIntelError::IoFailure {
        code: "STAGING_OPEN_SRC".to_string(),
    })?;
    let mut writer = File::create(dst).map_err(|_| DocIntelError::IoFailure {
        code: "STAGING_CREATE_DST".to_string(),
    })?;
    let mut buf = [0u8; 64 * 1024];
    let mut copied: u64 = 0;

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|_| DocIntelError::IoFailure {
                code: "STAGING_READ_SRC".to_string(),
            })?;
        if n == 0 {
            break;
        }
        copied = copied.saturating_add(n as u64);
        if copied > DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES {
            return Err(DocIntelError::limit_exceeded(
                "max_model_artifact_bytes",
                copied,
                DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES,
            ));
        }
        writer
            .write_all(&buf[..n])
            .map_err(|_| DocIntelError::IoFailure {
                code: "STAGING_WRITE_DST".to_string(),
            })?;
    }
    writer.sync_all().map_err(|_| DocIntelError::IoFailure {
        code: "STAGING_SYNC_DST".to_string(),
    })?;

    let verified = sha256_file_streaming(
        package_id,
        dst,
        expected_sha256,
        DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES,
    )?;
    if verified != expected_bytes {
        return Err(DocIntelError::ModelIntegrityFailed {
            model_id: package_id.to_string(),
            reason: format!(
                "offline artifact size mismatch (expected {}, got {})",
                expected_bytes, verified
            ),
        });
    }
    Ok(())
}

fn copy_dir_files(
    staged_dir: &Path,
    promote_tmp: &Path,
    manifest: &ModelPackageManifest,
) -> DocIntelResult<()> {
    fs::create_dir_all(promote_tmp).map_err(|_| DocIntelError::IoFailure {
        code: "PROMOTE_MKDIR".to_string(),
    })?;
    fs::copy(
        staged_dir.join("manifest.json"),
        promote_tmp.join("manifest.json"),
    )
    .map_err(|_| DocIntelError::IoFailure {
        code: "PROMOTE_COPY_MANIFEST".to_string(),
    })?;
    for entry in &manifest.files {
        let dst = promote_tmp.join(&entry.relative_path);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|_| DocIntelError::IoFailure {
                code: "PROMOTE_MKDIR_SUB".to_string(),
            })?;
        }
        fs::copy(staged_dir.join(&entry.relative_path), dst).map_err(|_| {
            DocIntelError::IoFailure {
                code: "PROMOTE_COPY_ARTIFACT".to_string(),
            }
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{sha256_bytes, ModelPackageKind, ModelPackageTier};
    use tempfile::tempdir;

    #[test]
    fn offline_bundle_and_single_file_import_verify_and_persist_with_zero_network(
    ) -> DocIntelResult<()> {
        let work = tempdir().map_err(|_| DocIntelError::IoFailure { code: "TMP".into() })?;
        let catalog_dir = work.path().join("catalog");
        let bundle_src = work.path().join("usb_bundle");
        fs::create_dir_all(bundle_src.join("weights")).map_err(|_| DocIntelError::IoFailure {
            code: "MKDIR".into(),
        })?;

        let det_bytes = b"ONNX_DET_OFFLINE_PAYLOAD_V1";
        let dict_bytes = b"A\nB\nC\n";
        fs::write(bundle_src.join("weights/det.onnx"), det_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "WRITE".into(),
            }
        })?;
        fs::write(bundle_src.join("weights/dict.txt"), dict_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "WRITE".into(),
            }
        })?;

        let manifest = ModelPackageManifest {
            schema_version: 1,
            package_id: "ppocr-v4-latin-tiny".to_string(),
            version: "4.0.0".to_string(),
            kind: ModelPackageKind::OcrBundle,
            tier: ModelPackageTier::Tiny,
            license: "Apache-2.0".to_string(),
            languages: vec!["en".to_string(), "fr".to_string()],
            files: vec![
                ModelFileEntry {
                    relative_path: "weights/det.onnx".to_string(),
                    sha256: sha256_bytes(det_bytes),
                    size_bytes: det_bytes.len() as u64,
                    download_url: None,
                },
                ModelFileEntry {
                    relative_path: "weights/dict.txt".to_string(),
                    sha256: sha256_bytes(dict_bytes),
                    size_bytes: dict_bytes.len() as u64,
                    download_url: None,
                },
            ],
            signature_hex: None,
        };
        let manifest_json =
            serde_json::to_string_pretty(&manifest).map_err(|e| DocIntelError::EngineFailure {
                subsystem: "models".into(),
                code: "SER".into(),
                detail: e.to_string(),
            })?;
        fs::write(bundle_src.join("manifest.json"), manifest_json).map_err(|_| {
            DocIntelError::IoFailure {
                code: "WRITE".into(),
            }
        })?;

        let cancel = CancelToken::new();
        let catalog = LocalModelCatalog::open(&catalog_dir)?;
        let installed = catalog.import_offline_bundle_dir(&bundle_src, &cancel)?;
        assert_eq!(installed.package_id, "ppocr-v4-latin-tiny");
        assert_eq!(installed.source, InstallSource::OfflineLocalFile);
        assert_eq!(
            installed.total_bytes,
            (det_bytes.len() + dict_bytes.len()) as u64
        );
        assert!(installed.install_dir.join("weights/det.onnx").is_file());

        // Single-file offline import also succeeds cleanly and persists across catalog reopen.
        let single_path = work.path().join("summary-tiny.onnx");
        let single_bytes = b"LOCAL_SUMMARY_MODEL_WEIGHTS";
        fs::write(&single_path, single_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE".into(),
        })?;
        let spec = OfflineSingleFileSpec {
            package_id: "summary-tiny".to_string(),
            version: "1.2.0".to_string(),
            kind: ModelPackageKind::Summarization,
            tier: ModelPackageTier::Tiny,
            license: "MIT".to_string(),
            languages: vec!["en".to_string()],
            target_relative_path: "summary.onnx".to_string(),
            expected_sha256: sha256_bytes(single_bytes),
        };
        let installed_single = catalog.import_offline_file(&spec, &single_path, &cancel)?;
        assert_eq!(installed_single.package_id, "summary-tiny");

        // Reopen catalog from disk to verify persistence and integrity re-check.
        let reopened = LocalModelCatalog::open(&catalog_dir)?;
        assert_eq!(reopened.list_installed()?.len(), 2);
        reopened.verify_installed("ppocr-v4-latin-tiny", &cancel)?;

        // Tampering with an installed file is caught cleanly by verify_installed.
        fs::write(
            installed.install_dir.join("weights/det.onnx"),
            b"CORRUPTED_BYTES",
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE".into(),
        })?;
        assert!(matches!(
            reopened.verify_installed("ppocr-v4-latin-tiny", &cancel),
            Err(DocIntelError::ModelIntegrityFailed { .. })
        ));

        reopened.remove_installed("ppocr-v4-latin-tiny")?;
        assert_eq!(reopened.list_installed()?.len(), 1);
        Ok(())
    }

    #[test]
    fn offline_import_rejects_bad_license_hash_mismatch_and_traversal() -> DocIntelResult<()> {
        let work = tempdir().map_err(|_| DocIntelError::IoFailure { code: "TMP".into() })?;
        let catalog = LocalModelCatalog::open(&work.path().join("catalog"))?;
        let single = work.path().join("bad.onnx");
        fs::write(&single, b"MODEL_DATA").map_err(|_| DocIntelError::IoFailure {
            code: "WRITE".into(),
        })?;
        let cancel = CancelToken::new();

        // Reject forbidden AGPL license.
        let agpl_spec = OfflineSingleFileSpec {
            package_id: "bad-agpl".to_string(),
            version: "1.0.0".to_string(),
            kind: ModelPackageKind::OcrBundle,
            tier: ModelPackageTier::Tiny,
            license: "AGPL-3.0".to_string(),
            languages: vec!["en".to_string()],
            target_relative_path: "bad.onnx".to_string(),
            expected_sha256: sha256_bytes(b"MODEL_DATA"),
        };
        assert!(matches!(
            catalog.import_offline_file(&agpl_spec, &single, &cancel),
            Err(DocIntelError::ModelIntegrityFailed { .. })
        ));

        // Reject SHA-256 mismatch and leave catalog completely untouched.
        let wrong_hash = OfflineSingleFileSpec {
            license: "Apache-2.0".to_string(),
            expected_sha256: "0".repeat(64),
            ..agpl_spec.clone()
        };
        assert!(matches!(
            catalog.import_offline_file(&wrong_hash, &single, &cancel),
            Err(DocIntelError::ModelIntegrityFailed { .. })
        ));

        // Reject relative path traversal.
        let traversal = OfflineSingleFileSpec {
            target_relative_path: "../escape.onnx".to_string(),
            license: "MIT".to_string(),
            expected_sha256: sha256_bytes(b"MODEL_DATA"),
            ..agpl_spec
        };
        assert!(catalog
            .import_offline_file(&traversal, &single, &cancel)
            .is_err());
        assert!(catalog.list_installed()?.is_empty());
        Ok(())
    }
}

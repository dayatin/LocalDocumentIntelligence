//! Local model package catalog, 100% offline import, Ed25519 + SHA-256 integrity
//! verification, multi-version persistence, and atomic rollback (`REQ-AI-005`, `REQ-AI-006`, `REQ-SEC-005`).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use docintel_types::{CancelToken, DocIntelError, DocIntelResult, ResourceLimits};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::signing::{SignatureEnforcement, TrustedKeyring};
use crate::types::{
    compute_package_digest, sha256_file_streaming, unix_epoch_secs, validate_permissive_license,
    validate_safe_segment, validate_sha256_hex, write_atomic_file, InstallSource,
    InstalledModelRecord, ModelFileEntry, ModelPackageManifest, OfflineSingleFileSpec,
    PackageVersionHistory,
};

const CATALOG_SCHEMA_VERSION_V1: u32 = 1;
const CATALOG_SCHEMA_VERSION_V2: u32 = 2;
/// Default safety cap per offline imported model artifact (`1 GiB`).
pub const DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedCatalogV1 {
    schema_version: u32,
    packages: BTreeMap<String, InstalledModelRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedCatalogState {
    schema_version: u32,
    signature_enforcement: SignatureEnforcement,
    keyring: TrustedKeyring,
    packages: BTreeMap<String, PackageVersionHistory>,
}

impl Default for PersistedCatalogState {
    fn default() -> Self {
        Self {
            schema_version: CATALOG_SCHEMA_VERSION_V2,
            signature_enforcement: SignatureEnforcement::OptionalUnsignedLocal,
            keyring: TrustedKeyring::new(),
            packages: BTreeMap::new(),
        }
    }
}

/// Thread-safe, zero-network local model & language-pack catalog persisted inside `root_dir`,
/// supporting versioned installations, Ed25519 + SHA-256 verification, and atomic rollback.
pub struct LocalModelCatalog {
    root_dir: PathBuf,
    catalog_path: PathBuf,
    staging_root: PathBuf,
    packages_root: PathBuf,
    state: Mutex<PersistedCatalogState>,
}

impl LocalModelCatalog {
    /// Opens or initializes an app-private local model catalog inside `root_dir`.
    ///
    /// Signed manifests and configured trusted keys automatically enforce `Ed25519` verification.
    pub fn open(root_dir: &Path) -> DocIntelResult<Self> {
        Self::open_internal(root_dir, None)
    }

    /// Opens or initializes a local catalog with strict Ed25519 signature verification enabled and
    /// pinned `trusted_keyring` keys merged into persistence (`REQ-AI-006`, `REQ-SEC-005`).
    pub fn open_strict(root_dir: &Path, trusted_keyring: TrustedKeyring) -> DocIntelResult<Self> {
        Self::open_internal(
            root_dir,
            Some((SignatureEnforcement::StrictSigned, trusted_keyring)),
        )
    }

    fn open_internal(
        root_dir: &Path,
        override_trust: Option<(SignatureEnforcement, TrustedKeyring)>,
    ) -> DocIntelResult<Self> {
        let staging_root = root_dir.join("staging");
        let packages_root = root_dir.join("packages");
        fs::create_dir_all(&staging_root).map_err(|_| DocIntelError::IoFailure {
            code: "CATALOG_MKDIR_STAGING".to_string(),
        })?;
        fs::create_dir_all(&packages_root).map_err(|_| DocIntelError::IoFailure {
            code: "CATALOG_MKDIR_PACKAGES".to_string(),
        })?;

        let catalog_path = root_dir.join("catalog.json");
        let mut state = if catalog_path.is_file() {
            let raw = fs::read_to_string(&catalog_path).map_err(|_| DocIntelError::IoFailure {
                code: "CATALOG_READ_FAILED".to_string(),
            })?;
            parse_persisted_catalog(&raw)?
        } else {
            PersistedCatalogState::default()
        };

        let has_override = override_trust.is_some();
        if let Some((enforcement, keyring)) = override_trust {
            state.signature_enforcement = enforcement;
            for (kid, hex_pk) in keyring.keys {
                state.keyring.add_key_hex(&kid, &hex_pk)?;
            }
        }

        let catalog = Self {
            root_dir: root_dir.to_path_buf(),
            catalog_path,
            staging_root,
            packages_root,
            state: Mutex::new(state),
        };
        if has_override {
            let guard = catalog.lock_state()?;
            catalog.persist_catalog_locked(&guard)?;
        }
        Ok(catalog)
    }

    /// Returns the catalog root directory.
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// Returns the persistent staging root used by staged offline imports & resumable downloads.
    pub fn staging_root(&self) -> &Path {
        &self.staging_root
    }

    /// Registers a trusted 32-byte Ed25519 publisher key (`64` hex chars) and optionally switches
    /// the catalog to [`SignatureEnforcement::StrictSigned`].
    pub fn register_trusted_key(
        &self,
        key_id: &str,
        public_key_hex: &str,
        enforce_strict: bool,
    ) -> DocIntelResult<()> {
        let mut guard = self.lock_state()?;
        guard.keyring.add_key_hex(key_id, public_key_hex)?;
        if enforce_strict {
            guard.signature_enforcement = SignatureEnforcement::StrictSigned;
        }
        self.persist_catalog_locked(&guard)
    }

    /// Updates [`SignatureEnforcement`] policy cleanly in `catalog.json`.
    pub fn set_signature_enforcement(&self, mode: SignatureEnforcement) -> DocIntelResult<()> {
        let mut guard = self.lock_state()?;
        guard.signature_enforcement = mode;
        self.persist_catalog_locked(&guard)
    }

    /// Returns active [`SignatureEnforcement`] mode.
    pub fn signature_enforcement(&self) -> SignatureEnforcement {
        self.state
            .lock()
            .map(|g| g.signature_enforcement)
            .unwrap_or(SignatureEnforcement::StrictSigned)
    }

    /// Returns a snapshot of trusted Ed25519 publisher keys.
    pub fn trusted_keyring(&self) -> TrustedKeyring {
        self.state
            .lock()
            .map(|g| g.keyring.clone())
            .unwrap_or_default()
    }

    /// Verifies `manifest`'s Ed25519 signature against this catalog's keyring and enforcement mode.
    ///
    /// Returns `Ok(Some(verified_key_id))` when cryptographically verified, `Ok(None)` only for
    /// unsigned manifests under [`SignatureEnforcement::OptionalUnsignedLocal`] when no keys enforce signing.
    pub fn verify_manifest_signature(
        &self,
        manifest: &ModelPackageManifest,
        force_require_signature: bool,
    ) -> DocIntelResult<Option<String>> {
        let (enforcement, keyring) = {
            let guard = self.lock_state()?;
            (guard.signature_enforcement, guard.keyring.clone())
        };

        let must_verify = force_require_signature
            || enforcement == SignatureEnforcement::StrictSigned
            || manifest.signature_hex.is_some()
            || !keyring.is_empty();

        if must_verify {
            let key_id = keyring.verify_manifest(manifest)?;
            Ok(Some(key_id))
        } else {
            Ok(None)
        }
    }

    /// Lists all active installed local packages sorted by `package_id`.
    pub fn list_installed(&self) -> DocIntelResult<Vec<InstalledModelRecord>> {
        let guard = self.lock_state()?;
        Ok(guard
            .packages
            .values()
            .filter_map(|hist| hist.versions.get(&hist.active_version).cloned())
            .collect())
    }

    /// Returns the active installed record for `package_id` if present.
    pub fn get_installed(&self, package_id: &str) -> DocIntelResult<Option<InstalledModelRecord>> {
        let guard = self.lock_state()?;
        Ok(guard
            .packages
            .get(package_id)
            .and_then(|hist| hist.versions.get(&hist.active_version).cloned()))
    }

    /// Returns complete multi-version history & rollback stack for `package_id`.
    pub fn get_version_history(&self, package_id: &str) -> DocIntelResult<PackageVersionHistory> {
        let guard = self.lock_state()?;
        guard
            .packages
            .get(package_id)
            .cloned()
            .ok_or_else(|| DocIntelError::ModelUnavailable {
                model_id: package_id.to_string(),
            })
    }

    /// Lists installed semantic versions for `package_id` (active version placed first).
    pub fn list_versions(&self, package_id: &str) -> DocIntelResult<Vec<String>> {
        let guard = self.lock_state()?;
        let hist =
            guard
                .packages
                .get(package_id)
                .ok_or_else(|| DocIntelError::ModelUnavailable {
                    model_id: package_id.to_string(),
                })?;
        let mut versions = Vec::with_capacity(hist.versions.len());
        versions.push(hist.active_version.clone());
        for v in hist.versions.keys() {
            if v != &hist.active_version {
                versions.push(v.clone());
            }
        }
        Ok(versions)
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
        let _ = self.verify_manifest_signature(&manifest, false)?;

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
            false,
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
            signer_key_id: None,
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

        // Standalone single-file imports bypass Ed25519 manifest requirement by design
        // because the user supplies explicit SHA-256 + SPDX license out of band.
        self.install_from_staged_dir_unchecked_sig(
            &manifest,
            staging_dir.path(),
            InstallSource::OfflineLocalFile,
            None,
            cancel,
        )
    }

    /// Verifies manifest signature (`Ed25519`) + every staged file's `SHA-256` + byte length,
    /// promotes into an immutable version directory preserving prior versions for instant atomic
    /// rollback, and updates `catalog.json` atomically.
    pub fn install_from_staged_dir(
        &self,
        manifest: &ModelPackageManifest,
        staged_dir: &Path,
        source: InstallSource,
        force_require_signature: bool,
        cancel: &CancelToken,
    ) -> DocIntelResult<InstalledModelRecord> {
        cancel.check("model_stage_verify_sig")?;
        manifest.validate(false, DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES)?;
        let verified_key_id = self.verify_manifest_signature(manifest, force_require_signature)?;
        self.install_from_staged_dir_unchecked_sig(
            manifest,
            staged_dir,
            source,
            verified_key_id,
            cancel,
        )
    }

    fn install_from_staged_dir_unchecked_sig(
        &self,
        manifest: &ModelPackageManifest,
        staged_dir: &Path,
        source: InstallSource,
        verified_key_id: Option<String>,
        cancel: &CancelToken,
    ) -> DocIntelResult<InstalledModelRecord> {
        cancel.check("model_stage_verify")?;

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

        // Write normalized manifest alongside staged artifacts before atomic promotion.
        let manifest_bytes =
            serde_json::to_vec_pretty(manifest).map_err(|err| DocIntelError::EngineFailure {
                subsystem: "models".to_string(),
                code: "MANIFEST_SERIALIZE_FAILED".to_string(),
                detail: err.to_string(),
            })?;
        write_atomic_file(&staged_dir.join("manifest.json"), &manifest_bytes)?;

        // Promote verified staging files into temporary staging directory adjacent to version target.
        let promote_tmp = pkg_parent.join(format!(".promote_{}", manifest.version));
        if promote_tmp.exists() {
            let _ = fs::remove_dir_all(&promote_tmp);
        }
        if let Err(err) = copy_dir_files(staged_dir, &promote_tmp, manifest) {
            let _ = fs::remove_dir_all(&promote_tmp);
            return Err(err);
        }

        // Back up same-version directory briefly so we can recover cleanly if rename fails.
        let backup_same_ver = pkg_parent.join(format!(".backup_{}", manifest.version));
        if backup_same_ver.exists() {
            let _ = fs::remove_dir_all(&backup_same_ver);
        }
        let had_existing_same_ver = if install_dir.exists() {
            fs::rename(&install_dir, &backup_same_ver).map_err(|_| {
                let _ = fs::remove_dir_all(&promote_tmp);
                DocIntelError::IoFailure {
                    code: "PKG_BACKUP_RENAME_FAILED".to_string(),
                }
            })?;
            true
        } else {
            false
        };

        if fs::rename(&promote_tmp, &install_dir).is_err() {
            let _ = fs::remove_dir_all(&promote_tmp);
            if had_existing_same_ver {
                let _ = fs::rename(&backup_same_ver, &install_dir);
            }
            return Err(DocIntelError::IoFailure {
                code: "PKG_PROMOTE_RENAME_FAILED".to_string(),
            });
        }

        let record = InstalledModelRecord {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            kind: manifest.kind,
            tier: manifest.tier,
            license: manifest.license.clone(),
            languages: manifest.languages.clone(),
            install_dir: install_dir.clone(),
            source,
            total_bytes,
            verified_sha256: compute_package_digest(manifest),
            signer_key_id: verified_key_id.clone(),
            signature_verified: verified_key_id.is_some(),
            installed_at_epoch_secs: unix_epoch_secs(),
            files: manifest.files.clone(),
        };

        // Update persistent catalog atomically; rollback directory swap if catalog persist fails!
        let persist_res = {
            let mut guard = self.lock_state()?;
            let entry = guard
                .packages
                .entry(manifest.package_id.clone())
                .or_insert_with(|| PackageVersionHistory {
                    package_id: manifest.package_id.clone(),
                    active_version: manifest.version.clone(),
                    previous_versions: Vec::new(),
                    versions: BTreeMap::new(),
                });

            if entry.active_version != manifest.version
                && entry.versions.contains_key(&entry.active_version)
            {
                let old_active = entry.active_version.clone();
                entry.previous_versions.retain(|v| v != &old_active);
                entry.previous_versions.push(old_active);
            }
            entry.previous_versions.retain(|v| v != &manifest.version);
            entry.active_version = manifest.version.clone();
            entry
                .versions
                .insert(manifest.version.clone(), record.clone());
            self.persist_catalog_locked(&guard)
        };

        if let Err(err) = persist_res {
            let _ = fs::remove_dir_all(&install_dir);
            if had_existing_same_ver {
                let _ = fs::rename(&backup_same_ver, &install_dir);
            }
            return Err(err);
        }

        if had_existing_same_ver {
            let _ = fs::remove_dir_all(&backup_same_ver);
        }
        Ok(record)
    }

    /// Atomically rolls back `package_id` to `target_version` (or the immediately previous healthy
    /// version when `target_version` is `None`), re-verifying SHA-256 and Ed25519 integrity BEFORE
    /// flipping the active catalog pointer (`REQ-AI-006`, `REQ-SEC-005`).
    pub fn rollback_package(
        &self,
        package_id: &str,
        target_version: Option<&str>,
        cancel: &CancelToken,
    ) -> DocIntelResult<InstalledModelRecord> {
        cancel.check("model_rollback_start")?;
        let candidate_record =
            {
                let guard = self.lock_state()?;
                let hist = guard.packages.get(package_id).ok_or_else(|| {
                    DocIntelError::ModelUnavailable {
                        model_id: package_id.to_string(),
                    }
                })?;

                let chosen_ver = match target_version {
                    Some(v) => v.to_string(),
                    None => hist.previous_versions.last().cloned().ok_or_else(|| {
                        DocIntelError::invalid_input(
                            "NO_ROLLBACK_VERSION",
                            format!("package '{package_id}' has no previous version for rollback"),
                        )
                    })?,
                };
                if chosen_ver == hist.active_version {
                    return Err(DocIntelError::invalid_input(
                        "ALREADY_ON_TARGET_VERSION",
                        format!("package '{package_id}' is already on version '{chosen_ver}'"),
                    ));
                }
                hist.versions.get(&chosen_ver).cloned().ok_or_else(|| {
                    DocIntelError::ModelUnavailable {
                        model_id: format!("{package_id}@{chosen_ver}"),
                    }
                })?
            };

        // Strictly verify the target rollback version on disk BEFORE modifying catalog state!
        self.verify_record_integrity(&candidate_record, cancel)?;

        let mut guard = self.lock_state()?;
        let hist =
            guard
                .packages
                .get_mut(package_id)
                .ok_or_else(|| DocIntelError::ModelUnavailable {
                    model_id: package_id.to_string(),
                })?;
        let failed_or_superseded = hist.active_version.clone();
        hist.previous_versions
            .retain(|v| v != &candidate_record.version);
        if failed_or_superseded != candidate_record.version
            && hist.versions.contains_key(&failed_or_superseded)
        {
            hist.previous_versions
                .retain(|v| v != &failed_or_superseded);
            hist.previous_versions.push(failed_or_superseded);
        }
        hist.active_version = candidate_record.version.clone();
        self.persist_catalog_locked(&guard)?;

        Ok(candidate_record)
    }

    /// Re-verifies every installed artifact for the active version of `package_id` against
    /// SHA-256 digests and (when signed or in strict mode) Ed25519 manifest signature.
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
        self.verify_record_integrity(&record, cancel)?;
        Ok(record)
    }

    /// Deletes a non-active historical version directory & metadata for `package_id`.
    pub fn remove_version(&self, package_id: &str, version: &str) -> DocIntelResult<()> {
        let removed_dir = {
            let mut guard = self.lock_state()?;
            let hist = guard.packages.get_mut(package_id).ok_or_else(|| {
                DocIntelError::ModelUnavailable {
                    model_id: package_id.to_string(),
                }
            })?;
            if hist.active_version == version {
                return Err(DocIntelError::invalid_input(
                    "CANNOT_REMOVE_ACTIVE_VERSION",
                    "cannot remove currently active model version; roll back or remove package instead",
                ));
            }
            let rec =
                hist.versions
                    .remove(version)
                    .ok_or_else(|| DocIntelError::ModelUnavailable {
                        model_id: format!("{package_id}@{version}"),
                    })?;
            hist.previous_versions.retain(|v| v != version);
            self.persist_catalog_locked(&guard)?;
            rec.install_dir
        };
        if removed_dir.exists() {
            fs::remove_dir_all(&removed_dir).map_err(|_| DocIntelError::IoFailure {
                code: "PKG_VERSION_REMOVE_FAILED".to_string(),
            })?;
        }
        Ok(())
    }

    /// Uninstalls `package_id` (all versions) from the local catalog and deletes its local files.
    pub fn remove_installed(&self, package_id: &str) -> DocIntelResult<()> {
        let dirs: Vec<PathBuf> = {
            let mut guard = self.lock_state()?;
            let hist = guard.packages.remove(package_id).ok_or_else(|| {
                DocIntelError::ModelUnavailable {
                    model_id: package_id.to_string(),
                }
            })?;
            self.persist_catalog_locked(&guard)?;
            hist.versions.into_values().map(|r| r.install_dir).collect()
        };

        for dir in dirs {
            if dir.exists() {
                fs::remove_dir_all(&dir).map_err(|_| DocIntelError::IoFailure {
                    code: "PKG_REMOVE_FAILED".to_string(),
                })?;
            }
        }
        let pkg_parent = self.packages_root.join(package_id);
        if pkg_parent.exists() {
            let _ = fs::remove_dir_all(&pkg_parent);
        }
        Ok(())
    }

    fn verify_record_integrity(
        &self,
        record: &InstalledModelRecord,
        cancel: &CancelToken,
    ) -> DocIntelResult<()> {
        // Verify on-disk manifest Ed25519 signature if recorded or strict mode enabled.
        let disk_manifest_path = record.install_dir.join("manifest.json");
        if record.signature_verified
            || self.signature_enforcement() == SignatureEnforcement::StrictSigned
        {
            let disk_manifest = ModelPackageManifest::from_json_file(&disk_manifest_path)?;
            let _ = self.verify_manifest_signature(&disk_manifest, true)?;
        }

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
        Ok(())
    }

    fn lock_state(&self) -> DocIntelResult<std::sync::MutexGuard<'_, PersistedCatalogState>> {
        self.state.lock().map_err(|_| DocIntelError::EngineFailure {
            subsystem: "models".to_string(),
            code: "MODEL_CATALOG_LOCK_POISONED".to_string(),
            detail: "local model catalog mutex poisoned".to_string(),
        })
    }

    fn persist_catalog_locked(&self, state: &PersistedCatalogState) -> DocIntelResult<()> {
        let bytes =
            serde_json::to_vec_pretty(state).map_err(|err| DocIntelError::EngineFailure {
                subsystem: "models".to_string(),
                code: "CATALOG_SERIALIZE_FAILED".to_string(),
                detail: err.to_string(),
            })?;
        write_atomic_file(&self.catalog_path, &bytes)
    }
}

fn parse_persisted_catalog(raw: &str) -> DocIntelResult<PersistedCatalogState> {
    #[derive(Deserialize)]
    struct VersionProbe {
        schema_version: u32,
    }
    let probe: VersionProbe =
        serde_json::from_str(raw).map_err(|err| DocIntelError::StorageFailure {
            code: "CATALOG_CORRUPT".to_string(),
            detail: format!("failed to parse local model catalog JSON: {err}"),
        })?;

    match probe.schema_version {
        CATALOG_SCHEMA_VERSION_V2 => {
            serde_json::from_str(raw).map_err(|err| DocIntelError::StorageFailure {
                code: "CATALOG_CORRUPT".to_string(),
                detail: format!("failed to parse v2 model catalog JSON: {err}"),
            })
        }
        CATALOG_SCHEMA_VERSION_V1 => {
            let v1: PersistedCatalogV1 =
                serde_json::from_str(raw).map_err(|err| DocIntelError::StorageFailure {
                    code: "CATALOG_CORRUPT".to_string(),
                    detail: format!("failed to parse v1 model catalog JSON: {err}"),
                })?;
            let mut migrated = BTreeMap::new();
            for (pkg_id, rec) in v1.packages {
                let mut versions = BTreeMap::new();
                let active_ver = rec.version.clone();
                versions.insert(active_ver.clone(), rec);
                migrated.insert(
                    pkg_id.clone(),
                    PackageVersionHistory {
                        package_id: pkg_id,
                        active_version: active_ver,
                        previous_versions: Vec::new(),
                        versions,
                    },
                );
            }
            Ok(PersistedCatalogState {
                schema_version: CATALOG_SCHEMA_VERSION_V2,
                signature_enforcement: SignatureEnforcement::OptionalUnsignedLocal,
                keyring: TrustedKeyring::new(),
                packages: migrated,
            })
        }
        other => Err(DocIntelError::StorageFailure {
            code: "CATALOG_VERSION_MISMATCH".to_string(),
            detail: format!("unsupported catalog version {other}"),
        }),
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
    use crate::signing::{sign_manifest_with_seed, verifying_key_hex_from_seed};
    use crate::types::{sha256_bytes, ModelPackageKind, ModelPackageTier};
    use tempfile::tempdir;

    fn build_signed_bundle(
        dir: &Path,
        pkg_id: &str,
        version: &str,
        bytes: &[u8],
        key_id: &str,
        seed: &[u8; 32],
    ) -> DocIntelResult<ModelPackageManifest> {
        fs::create_dir_all(dir.join("weights")).map_err(|_| DocIntelError::IoFailure {
            code: "MKDIR".into(),
        })?;
        fs::write(dir.join("weights/model.onnx"), bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE".into(),
        })?;
        let mut manifest = ModelPackageManifest {
            schema_version: 1,
            package_id: pkg_id.to_string(),
            version: version.to_string(),
            kind: ModelPackageKind::OcrBundle,
            tier: ModelPackageTier::Tiny,
            license: "Apache-2.0".to_string(),
            languages: vec!["en".to_string()],
            files: vec![ModelFileEntry {
                relative_path: "weights/model.onnx".to_string(),
                sha256: sha256_bytes(bytes),
                size_bytes: bytes.len() as u64,
                download_url: None,
            }],
            signer_key_id: None,
            signature_hex: None,
        };
        sign_manifest_with_seed(&mut manifest, key_id, seed)?;
        let json =
            serde_json::to_string_pretty(&manifest).map_err(|e| DocIntelError::EngineFailure {
                subsystem: "models".into(),
                code: "SER".into(),
                detail: e.to_string(),
            })?;
        fs::write(dir.join("manifest.json"), json).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE".into(),
        })?;
        Ok(manifest)
    }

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
            signer_key_id: None,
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

    #[test]
    fn ed25519_verification_rejects_tamper_and_supports_atomic_version_rollback(
    ) -> DocIntelResult<()> {
        let work = tempdir().map_err(|_| DocIntelError::IoFailure { code: "TMP".into() })?;
        let seed_trusted = [0x42u8; 32];
        let seed_rogue = [0x99u8; 32];
        let pub_hex = verifying_key_hex_from_seed(&seed_trusted);

        let mut keyring = TrustedKeyring::new();
        keyring.add_key_hex("docintel-prod-1", &pub_hex)?;
        let catalog = LocalModelCatalog::open_strict(&work.path().join("strict_cat"), keyring)?;
        let cancel = CancelToken::new();

        // 1. Signed v1.0.0 installs cleanly under StrictSigned enforcement.
        let v1_dir = work.path().join("src_v1");
        build_signed_bundle(
            &v1_dir,
            "ppocr-signed",
            "1.0.0",
            b"ONNX_V1_WEIGHTS",
            "docintel-prod-1",
            &seed_trusted,
        )?;
        let r1 = catalog.import_offline_bundle_dir(&v1_dir, &cancel)?;
        assert!(r1.signature_verified);
        assert_eq!(r1.signer_key_id.as_deref(), Some("docintel-prod-1"));

        // 2. Signed v1.1.0 upgrades active pointer while retaining v1.0.0 on disk for rollback.
        let v11_dir = work.path().join("src_v11");
        build_signed_bundle(
            &v11_dir,
            "ppocr-signed",
            "1.1.0",
            b"ONNX_V11_UPGRADED",
            "docintel-prod-1",
            &seed_trusted,
        )?;
        let r11 = catalog.import_offline_bundle_dir(&v11_dir, &cancel)?;
        assert_eq!(r11.version, "1.1.0");
        assert_eq!(
            catalog.list_versions("ppocr-signed")?,
            vec!["1.1.0".to_string(), "1.0.0".to_string()]
        );

        // 3. Reject unsigned manifest in strict mode (v1.1.0 stays active untouched).
        let unsigned_dir = work.path().join("src_unsigned");
        build_signed_bundle(
            &unsigned_dir,
            "ppocr-signed",
            "1.2.0",
            b"ONNX_V12",
            "docintel-prod-1",
            &seed_trusted,
        )?;
        let mut unsigned_m =
            ModelPackageManifest::from_json_file(&unsigned_dir.join("manifest.json"))?;
        unsigned_m.signature_hex = None;
        fs::write(
            unsigned_dir.join("manifest.json"),
            serde_json::to_vec(&unsigned_m).unwrap_or_default(),
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE".into(),
        })?;
        assert!(matches!(
            catalog.import_offline_bundle_dir(&unsigned_dir, &cancel),
            Err(DocIntelError::ModelIntegrityFailed { .. })
        ));
        assert_eq!(
            catalog.get_installed("ppocr-signed")?.map(|r| r.version),
            Some("1.1.0".to_string())
        );

        // 4. Reject untrusted / rogue Ed25519 key signature.
        let rogue_dir = work.path().join("src_rogue");
        build_signed_bundle(
            &rogue_dir,
            "ppocr-signed",
            "1.2.0",
            b"ONNX_V12_ROGUE",
            "rogue-key",
            &seed_rogue,
        )?;
        assert!(matches!(
            catalog.import_offline_bundle_dir(&rogue_dir, &cancel),
            Err(DocIntelError::ModelIntegrityFailed { .. })
        ));

        // 5. Reject manifest metadata tampering after valid signature (changed version).
        let tamper_dir = work.path().join("src_tamper");
        build_signed_bundle(
            &tamper_dir,
            "ppocr-signed",
            "1.2.0",
            b"ONNX_V12",
            "docintel-prod-1",
            &seed_trusted,
        )?;
        let mut tampered_m =
            ModelPackageManifest::from_json_file(&tamper_dir.join("manifest.json"))?;
        tampered_m.license = "MIT".to_string(); // breaks canonical Ed25519 signature!
        fs::write(
            tamper_dir.join("manifest.json"),
            serde_json::to_vec(&tampered_m).unwrap_or_default(),
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE".into(),
        })?;
        assert!(matches!(
            catalog.import_offline_bundle_dir(&tamper_dir, &cancel),
            Err(DocIntelError::ModelIntegrityFailed { .. })
        ));

        // 6. Reject binary weight tampering even when manifest signature is valid.
        let bad_weight_dir = work.path().join("src_bad_bin");
        build_signed_bundle(
            &bad_weight_dir,
            "ppocr-signed",
            "1.2.0",
            b"LEGIT_WEIGHTS",
            "docintel-prod-1",
            &seed_trusted,
        )?;
        fs::write(
            bad_weight_dir.join("weights/model.onnx"),
            b"EVIL__WEIGHTS", // same byte length, flipped bytes -> SHA-256 mismatch!
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE".into(),
        })?;
        assert!(matches!(
            catalog.import_offline_bundle_dir(&bad_weight_dir, &cancel),
            Err(DocIntelError::ModelIntegrityFailed { .. })
        ));

        // Active version MUST still be 1.1.0 with zero broken state on disk!
        let current = catalog.verify_installed("ppocr-signed", &cancel)?;
        assert_eq!(current.version, "1.1.0");

        // 7. Atomic rollback back to v1.0.0 succeeds cleanly and persists across reopen.
        let rolled = catalog.rollback_package("ppocr-signed", None, &cancel)?;
        assert_eq!(rolled.version, "1.0.0");
        assert_eq!(
            fs::read(rolled.install_dir.join("weights/model.onnx")).unwrap_or_default(),
            b"ONNX_V1_WEIGHTS"
        );
        let reopened = LocalModelCatalog::open(&work.path().join("strict_cat"))?;
        assert_eq!(
            reopened.get_installed("ppocr-signed")?.map(|r| r.version),
            Some("1.0.0".to_string())
        );

        // 8. Corrupting archived v1.1.0 on disk causes rollback to fail cleanly while leaving v1.0.0 active!
        fs::write(
            r11.install_dir.join("weights/model.onnx"),
            b"CORRUPTED_ARCHIVED",
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE".into(),
        })?;
        assert!(matches!(
            reopened.rollback_package("ppocr-signed", Some("1.1.0"), &cancel),
            Err(DocIntelError::ModelIntegrityFailed { .. })
        ));
        assert_eq!(
            reopened.get_installed("ppocr-signed")?.map(|r| r.version),
            Some("1.0.0".to_string())
        );

        Ok(())
    }
}

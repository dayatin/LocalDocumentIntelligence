//! Domain models, manifest schema, license/hash verification helpers, and download policies
//! for `docintel-models` (`REQ-AI-005`, `0.2.3`).

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use docintel_types::{DocIntelError, DocIntelResult, ResourceLimits};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Logical category of an installable local AI model, language pack, or update bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelPackageKind {
    /// PaddleOCR ONNX detector + recognizer bundle.
    OcrBundle,
    /// Script-specific OCR dictionary / recognition language pack.
    LanguagePack,
    /// Dedicated document layout or table structure ONNX model.
    LayoutOrTable,
    /// Local summarization, classification, or extraction neural model.
    Summarization,
    /// Offline-verified signed application update payload.
    AppUpdate,
}

/// Footprint / quality tier matching `docintel-ai::ModelTierPref` (`6.4.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelPackageTier {
    /// Compact quantized model suited for Tier A memory budgets.
    Tiny,
    /// Balanced speed/accuracy model for Tier B devices.
    Standard,
    /// High-accuracy model for Tier C desktops.
    Accurate,
}

/// Provenance indicating how a local model package entered the local registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallSource {
    /// Imported 100% offline from a user-selected local directory or file.
    OfflineLocalFile,
    /// Downloaded via explicit user opt-in HTTPS fetch.
    OptInHttpsDownload,
}

/// Single verified artifact entry inside a [`ModelPackageManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFileEntry {
    /// Relative path inside the package root (validated against path traversal).
    pub relative_path: String,
    /// Lowercase or uppercase 64-character hex SHA-256 digest.
    pub sha256: String,
    /// Exact expected byte length on disk.
    pub size_bytes: u64,
    /// Optional HTTPS download URL (`None` for purely offline bundles).
    pub download_url: Option<String>,
}

/// Portable package manifest (`manifest.json`) describing an offline or downloadable bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelPackageManifest {
    /// Manifest schema version (`1`).
    pub schema_version: u32,
    /// Unique safe package identifier (e.g., `"ppocr-v4-en-tiny"`).
    pub package_id: String,
    /// Semantic package version string (e.g., `"1.0.0"`).
    pub version: String,
    /// Package functional kind.
    pub kind: ModelPackageKind,
    /// Model footprint tier (`Tiny`, `Standard`, `Accurate`).
    pub tier: ModelPackageTier,
    /// Permissive SPDX license expression (`Apache-2.0`, `MIT`, `BSD-3-Clause`, etc.).
    pub license: String,
    /// Supported BCP-47 languages or script tags.
    pub languages: Vec<String>,
    /// Files included in the package.
    pub files: Vec<ModelFileEntry>,
    /// Optional trusted key identifier whose Ed25519 key signed this manifest.
    #[serde(default)]
    pub signer_key_id: Option<String>,
    /// Hex-encoded Ed25519 manifest signature verified strictly before registry promotion (`6.6.1`).
    #[serde(default)]
    pub signature_hex: Option<String>,
}

impl ModelPackageManifest {
    /// Parses a [`ModelPackageManifest`] from a JSON string.
    pub fn from_json_str(raw: &str) -> DocIntelResult<Self> {
        serde_json::from_str(raw).map_err(|err| {
            DocIntelError::invalid_input(
                "INVALID_MODEL_MANIFEST",
                format!("malformed model package manifest JSON: {err}"),
            )
        })
    }

    /// Reads and validates a [`ModelPackageManifest`] from `path`.
    pub fn from_json_file(path: &Path) -> DocIntelResult<Self> {
        let raw = fs::read_to_string(path).map_err(|_| DocIntelError::ModelUnavailable {
            model_id: "manifest.json".to_string(),
        })?;
        Self::from_json_str(&raw)
    }

    /// Serializes this manifest into pretty-printed JSON.
    pub fn to_json_pretty(&self) -> DocIntelResult<String> {
        serde_json::to_string_pretty(self).map_err(|err| DocIntelError::EngineFailure {
            subsystem: "models".to_string(),
            code: "MANIFEST_SERIALIZE_FAILED".to_string(),
            detail: err.to_string(),
        })
    }

    /// Validates schema version, identifiers, Tier 1–3 permissive license, file traversal safety,
    /// SHA-256 format, size caps, and optional download URL scheme.
    pub fn validate(
        &self,
        require_https_urls: bool,
        max_artifact_bytes: u64,
    ) -> DocIntelResult<()> {
        if self.schema_version != 1 {
            return Err(DocIntelError::invalid_input(
                "UNSUPPORTED_MANIFEST_VERSION",
                format!("expected schema_version 1, got {}", self.schema_version),
            ));
        }
        validate_safe_segment("package_id", &self.package_id)?;
        validate_safe_segment("version", &self.version)?;
        validate_permissive_license(&self.package_id, &self.license)?;

        if self.files.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_PACKAGE_FILES",
                "model manifest must declare at least one file",
            ));
        }

        let mut total_bytes: u64 = 0;
        for file in &self.files {
            ResourceLimits::validate_safe_relative_path(&file.relative_path)?;
            validate_sha256_hex(&self.package_id, &file.sha256)?;
            if file.size_bytes == 0 {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_MODEL_FILE_ENTRY",
                    "manifest file entry size_bytes must be > 0",
                ));
            }
            if file.size_bytes > max_artifact_bytes {
                return Err(DocIntelError::limit_exceeded(
                    "max_model_artifact_bytes",
                    file.size_bytes,
                    max_artifact_bytes,
                ));
            }
            total_bytes = total_bytes.checked_add(file.size_bytes).ok_or_else(|| {
                DocIntelError::limit_exceeded(
                    "max_model_package_bytes",
                    u64::MAX,
                    max_artifact_bytes,
                )
            })?;
            if let Some(ref url) = file.download_url {
                validate_download_url(url, require_https_urls)?;
            }
        }
        if total_bytes > max_artifact_bytes.saturating_mul(16) {
            return Err(DocIntelError::limit_exceeded(
                "max_model_package_bytes",
                total_bytes,
                max_artifact_bytes.saturating_mul(16),
            ));
        }
        Ok(())
    }
}

/// Specification used when importing a standalone single local model file offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineSingleFileSpec {
    /// Safe target package identifier.
    pub package_id: String,
    /// Safe package version string.
    pub version: String,
    /// Package functional kind.
    pub kind: ModelPackageKind,
    /// Package footprint tier.
    pub tier: ModelPackageTier,
    /// Permissive SPDX license expression.
    pub license: String,
    /// Supported BCP-47 languages or script tags.
    pub languages: Vec<String>,
    /// Safe target filename inside the installed package directory (e.g., `"model.onnx"`).
    pub target_relative_path: String,
    /// Expected lowercase/uppercase hex SHA-256 digest of the source file.
    pub expected_sha256: String,
}

/// Persistent catalog record for a verified locally installed model package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledModelRecord {
    /// Unique package identifier.
    pub package_id: String,
    /// Installed semantic version string.
    pub version: String,
    /// Package functional kind.
    pub kind: ModelPackageKind,
    /// Package footprint tier.
    pub tier: ModelPackageTier,
    /// Permissive SPDX license expression.
    pub license: String,
    /// Supported BCP-47 languages or script tags.
    pub languages: Vec<String>,
    /// Local app-private directory containing the installed verified package files.
    pub install_dir: PathBuf,
    /// Provenance (`OfflineLocalFile` vs `OptInHttpsDownload`).
    pub source: InstallSource,
    /// Cumulative verified byte size across all files in the package.
    pub total_bytes: u64,
    /// Package-level SHA-256 summary computed over sorted `(relative_path, sha256)` pairs.
    pub verified_sha256: String,
    /// Verified publisher `signer_key_id` when signed with Ed25519 (`6.6.1`).
    #[serde(default)]
    pub signer_key_id: Option<String>,
    /// `true` when an Ed25519 manifest signature was cryptographically verified before installation.
    #[serde(default)]
    pub signature_verified: bool,
    /// Unix epoch installation timestamp in seconds.
    pub installed_at_epoch_secs: u64,
    /// Verified manifest file entries.
    pub files: Vec<ModelFileEntry>,
}

/// Multi-version history entry persisted per `package_id` enabling atomic upgrades & rollback (`6.6.1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageVersionHistory {
    /// Unique package identifier.
    pub package_id: String,
    /// Currently active verified version string.
    pub active_version: String,
    /// Ordered rollback stack of previously installed healthy versions (most recent last).
    pub previous_versions: Vec<String>,
    /// All installed immutable version records keyed by `version`.
    pub versions: std::collections::BTreeMap<String, InstalledModelRecord>,
}

/// Security and privacy policy gating optional network downloads (`REQ-AI-005`, `0.1.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadPolicy {
    /// When `true` (default privacy posture), ALL outbound network calls are blocked before opening sockets.
    pub offline_lock_enabled: bool,
    /// Explicit user opt-in confirmation required before any remote model fetch (`false` default).
    pub user_opt_in_confirmed: bool,
    /// Enforces `https://` transport (`true` default; set `false` only for loopback test servers).
    pub require_https: bool,
    /// Requires valid Ed25519 manifest signature under catalog's [`TrustedKeyring`] (`true` default).
    pub require_signed_manifest: bool,
    /// Maximum single artifact size allowed in bytes (`1 GiB` default).
    pub max_artifact_bytes: u64,
    /// Connection establishment timeout in milliseconds.
    pub connect_timeout_ms: u64,
    /// Socket body read timeout in milliseconds.
    pub read_timeout_ms: u64,
}

impl Default for DownloadPolicy {
    fn default() -> Self {
        Self {
            offline_lock_enabled: true,
            user_opt_in_confirmed: false,
            require_https: true,
            require_signed_manifest: true,
            max_artifact_bytes: 1024 * 1024 * 1024,
            connect_timeout_ms: 15_000,
            read_timeout_ms: 60_000,
        }
    }
}

/// Progress update emitted during an opt-in resumable model download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadProgress {
    /// Target package identifier.
    pub package_id: String,
    /// Relative path of the artifact currently transferring.
    pub file_rel_path: String,
    /// Total bytes present on disk for this artifact so far (including resumed prefix).
    pub bytes_downloaded: u64,
    /// Expected total artifact bytes when known.
    pub total_bytes: Option<u64>,
    /// Starting byte offset when resumed from a prior `.part` file (`0` for fresh transfers).
    pub resumed_from_bytes: u64,
}

/// Validates a path segment (`package_id` or `version`) against empty values or traversal chars.
pub fn validate_safe_segment(field: &str, value: &str) -> DocIntelResult<()> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(DocIntelError::invalid_input(
            "INVALID_PACKAGE_SEGMENT",
            format!("{field} must be 1..=128 characters"),
        ));
    }
    if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err(DocIntelError::invalid_input(
            "PATH_TRAVERSAL_REJECTED",
            format!("{field} contains disallowed traversal sequence"),
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_PACKAGE_SEGMENT",
            format!("{field} may only contain ASCII alphanumerics, '-', '_', '.'"),
        ));
    }
    Ok(())
}

/// Validates permissive Tier 1–3 SPDX license metadata (`0.1.3`), rejecting copyleft / NC / missing tags.
pub fn validate_permissive_license(package_id: &str, license: &str) -> DocIntelResult<()> {
    let norm = license.trim().to_ascii_uppercase();
    if norm.is_empty() {
        return Err(DocIntelError::ModelIntegrityFailed {
            model_id: package_id.to_string(),
            reason: "missing SPDX license metadata".to_string(),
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
        "UNLICENSED",
    ] {
        if norm.contains(forbidden) {
            return Err(DocIntelError::ModelIntegrityFailed {
                model_id: package_id.to_string(),
                reason: format!("disallowed license policy match: {forbidden}"),
            });
        }
    }
    Ok(())
}

/// Validates that `hex_digest` is a 64-character hexadecimal SHA-256 string and normalizes lowercase.
pub fn validate_sha256_hex(package_id: &str, hex_digest: &str) -> DocIntelResult<String> {
    let norm = hex_digest.trim().to_ascii_lowercase();
    if norm.len() != 64 || !norm.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(DocIntelError::ModelIntegrityFailed {
            model_id: package_id.to_string(),
            reason: "malformed SHA-256 hex digest".to_string(),
        });
    }
    Ok(norm)
}

/// Validates an optional remote download URL (`https://` enforced in production).
pub fn validate_download_url(url: &str, require_https: bool) -> DocIntelResult<()> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.chars().any(char::is_control) {
        return Err(DocIntelError::invalid_input(
            "INVALID_MODEL_URL",
            "download URL is empty, oversized, or contains control characters",
        ));
    }
    if require_https {
        if !trimmed.starts_with("https://") {
            return Err(DocIntelError::invalid_input(
                "INSECURE_URL_REJECTED",
                "remote model downloads must use HTTPS",
            ));
        }
    } else if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err(DocIntelError::invalid_input(
            "INVALID_MODEL_URL",
            "download URL must use https:// or http://",
        ));
    }
    // Reject embedded `user:pass@host` authority patterns.
    if let Some((_, rest)) = trimmed.split_once("://") {
        let authority = rest.split('/').next().unwrap_or("");
        if authority.is_empty() || authority.contains('@') {
            return Err(DocIntelError::invalid_input(
                "INVALID_MODEL_URL",
                "URL authority is empty or contains embedded credentials",
            ));
        }
    }
    Ok(())
}

/// Computes lowercase hex SHA-256 over a byte slice.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Computes streaming lowercase hex SHA-256 and exact byte count for `path` without unbounded buffering.
pub fn sha256_file_streaming(
    package_id: &str,
    path: &Path,
    expected_sha256: &str,
    max_bytes: u64,
) -> DocIntelResult<u64> {
    let expected_norm = validate_sha256_hex(package_id, expected_sha256)?;
    let meta = fs::metadata(path).map_err(|_| DocIntelError::ModelUnavailable {
        model_id: package_id.to_string(),
    })?;
    if !meta.is_file() {
        return Err(DocIntelError::ModelUnavailable {
            model_id: package_id.to_string(),
        });
    }
    if meta.len() > max_bytes {
        return Err(DocIntelError::limit_exceeded(
            "max_model_artifact_bytes",
            meta.len(),
            max_bytes,
        ));
    }

    let mut file = File::open(path).map_err(|_| DocIntelError::IoFailure {
        code: "MODEL_OPEN_FAILED".to_string(),
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;

    loop {
        let n = file.read(&mut buf).map_err(|_| DocIntelError::IoFailure {
            code: "MODEL_READ_FAILED".to_string(),
        })?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_model_artifact_bytes",
                total,
                max_bytes,
            ));
        }
        hasher.update(&buf[..n]);
    }

    let actual_hex = hex::encode(hasher.finalize());
    if actual_hex != expected_norm {
        return Err(DocIntelError::ModelIntegrityFailed {
            model_id: package_id.to_string(),
            reason: format!(
                "SHA-256 mismatch (expected {}, got {})",
                &expected_norm[..12],
                &actual_hex[..12]
            ),
        });
    }
    Ok(total)
}

/// Computes a deterministic package-level SHA-256 digest over manifest metadata and file hashes.
pub fn compute_package_digest(manifest: &ModelPackageManifest) -> String {
    let mut entries: Vec<(&str, String)> = manifest
        .files
        .iter()
        .map(|f| {
            (
                f.relative_path.as_str(),
                f.sha256.trim().to_ascii_lowercase(),
            )
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));

    let mut hasher = Sha256::new();
    hasher.update(manifest.package_id.as_bytes());
    hasher.update(b":");
    hasher.update(manifest.version.as_bytes());
    for (rel, sha) in entries {
        hasher.update(b"\n");
        hasher.update(rel.as_bytes());
        hasher.update(b"=");
        hasher.update(sha.as_bytes());
    }
    hex::encode(hasher.finalize())
}

/// Persists `bytes` atomically inside `dest.parent()` using a temporary file and rename.
pub fn write_atomic_file(dest: &Path, bytes: &[u8]) -> DocIntelResult<()> {
    let parent = dest.parent().ok_or_else(|| DocIntelError::IoFailure {
        code: "ATOMIC_NO_PARENT".to_string(),
    })?;
    fs::create_dir_all(parent).map_err(|_| DocIntelError::IoFailure {
        code: "ATOMIC_MKDIR_FAILED".to_string(),
    })?;

    let mut tmp =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| DocIntelError::IoFailure {
            code: "ATOMIC_TMP_CREATE".to_string(),
        })?;
    tmp.write_all(bytes).map_err(|_| DocIntelError::IoFailure {
        code: "ATOMIC_TMP_WRITE".to_string(),
    })?;
    tmp.as_file()
        .sync_all()
        .map_err(|_| DocIntelError::IoFailure {
            code: "ATOMIC_TMP_SYNC".to_string(),
        })?;
    tmp.persist(dest).map_err(|_| DocIntelError::IoFailure {
        code: "ATOMIC_PERSIST_FAILED".to_string(),
    })?;
    Ok(())
}

/// Returns current UNIX epoch timestamp in seconds (`>= 0`).
pub fn unix_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

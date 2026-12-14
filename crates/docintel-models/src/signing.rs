//! Pure-Rust Ed25519 cryptographic signature verification and trusted keyring management
//! for `docintel-models` manifests and updates (`REQ-AI-006`, `REQ-SEC-005`).

use std::collections::BTreeMap;

use docintel_types::{DocIntelError, DocIntelResult};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::types::{
    validate_safe_segment, ModelPackageKind, ModelPackageManifest, ModelPackageTier,
};

const SIGNING_DOMAIN_PREFIX: &[u8] = b"DOCINTEL_MODEL_MANIFEST_V1\0";

/// Trust mode governing whether model bundles must present a valid Ed25519 signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureEnforcement {
    /// Reject any bundle missing a valid Ed25519 signature under a trusted key (production default).
    StrictSigned,
    /// Require valid Ed25519 verification whenever `signature_hex` or trusted keys are configured;
    /// allow unsigned manifests solely for explicit air-gapped local SHA-256 bundles.
    OptionalUnsignedLocal,
}

/// Persistent keyring mapping trusted publisher `key_id` strings to 32-byte Ed25519 verifying keys.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedKeyring {
    /// Hex-encoded 32-byte Ed25519 public verifying keys keyed by safe `key_id`.
    pub keys: BTreeMap<String, String>,
}

impl TrustedKeyring {
    /// Creates an empty [`TrustedKeyring`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a trusted 32-byte Ed25519 public key (`64` hex characters) under `key_id`.
    pub fn add_key_hex(&mut self, key_id: &str, public_key_hex: &str) -> DocIntelResult<()> {
        validate_safe_segment("key_id", key_id)?;
        let _vk = parse_verifying_key_hex(key_id, public_key_hex)?;
        self.keys.insert(
            key_id.trim().to_string(),
            public_key_hex.trim().to_ascii_lowercase(),
        );
        Ok(())
    }

    /// Removes `key_id` from the trusted keyring; returns `true` if previously present.
    pub fn remove_key(&mut self, key_id: &str) -> bool {
        self.keys.remove(key_id).is_some()
    }

    /// Returns `true` when zero verifying keys are registered.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Strictly verifies `manifest`'s Ed25519 signature against this keyring (`verify_strict`),
    /// returning the verified `key_id` on success.
    pub fn verify_manifest(&self, manifest: &ModelPackageManifest) -> DocIntelResult<String> {
        let sig_hex = manifest.signature_hex.as_deref().ok_or_else(|| {
            DocIntelError::ModelIntegrityFailed {
                model_id: manifest.package_id.clone(),
                reason: "manifest missing mandatory Ed25519 signature".to_string(),
            }
        })?;
        let signature = parse_signature_hex(&manifest.package_id, sig_hex)?;
        let payload = canonical_manifest_signing_bytes(manifest);

        if let Some(ref kid) = manifest.signer_key_id {
            let pub_hex =
                self.keys
                    .get(kid)
                    .ok_or_else(|| DocIntelError::ModelIntegrityFailed {
                        model_id: manifest.package_id.clone(),
                        reason: format!("signer key_id '{kid}' is not in trusted keyring"),
                    })?;
            let vk = parse_verifying_key_hex(kid, pub_hex)?;
            vk.verify_strict(&payload, &signature).map_err(|_| {
                DocIntelError::ModelIntegrityFailed {
                    model_id: manifest.package_id.clone(),
                    reason: format!("Ed25519 signature verification failed for key '{kid}'"),
                }
            })?;
            return Ok(kid.clone());
        }

        if self.keys.is_empty() {
            return Err(DocIntelError::ModelIntegrityFailed {
                model_id: manifest.package_id.clone(),
                reason: "no trusted Ed25519 keys registered in keyring".to_string(),
            });
        }

        for (kid, pub_hex) in &self.keys {
            if let Ok(vk) = parse_verifying_key_hex(kid, pub_hex) {
                if vk.verify_strict(&payload, &signature).is_ok() {
                    return Ok(kid.clone());
                }
            }
        }

        Err(DocIntelError::ModelIntegrityFailed {
            model_id: manifest.package_id.clone(),
            reason: "Ed25519 signature did not match any trusted key".to_string(),
        })
    }
}

/// Deterministic canonical byte representation signed by publisher Ed25519 keys.
///
/// Covers schema version, package ID, version, kind, tier, license, `signer_key_id`,
/// sorted BCP-47 languages, and sorted `(relative_path, size_bytes, lowercase sha256)` entries.
pub fn canonical_manifest_signing_bytes(manifest: &ModelPackageManifest) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    out.extend_from_slice(SIGNING_DOMAIN_PREFIX);

    let push_field = |buf: &mut Vec<u8>, tag: &[u8], val: &[u8]| {
        buf.extend_from_slice(tag);
        buf.push(b':');
        buf.extend_from_slice(&(val.len() as u32).to_le_bytes());
        buf.extend_from_slice(val);
        buf.push(b'\n');
    };

    let schema_str = manifest.schema_version.to_string();
    push_field(&mut out, b"schema", schema_str.as_bytes());
    push_field(
        &mut out,
        b"package_id",
        manifest.package_id.trim().as_bytes(),
    );
    push_field(&mut out, b"version", manifest.version.trim().as_bytes());
    push_field(&mut out, b"kind", kind_slug(manifest.kind).as_bytes());
    push_field(&mut out, b"tier", tier_slug(manifest.tier).as_bytes());
    push_field(&mut out, b"license", manifest.license.trim().as_bytes());
    push_field(
        &mut out,
        b"signer_key_id",
        manifest.signer_key_id.as_deref().unwrap_or("").as_bytes(),
    );

    let mut langs: Vec<&str> = manifest.languages.iter().map(|s| s.trim()).collect();
    langs.sort_unstable();
    for lang in langs {
        push_field(&mut out, b"lang", lang.as_bytes());
    }

    let mut files: Vec<(&str, u64, String)> = manifest
        .files
        .iter()
        .map(|f| {
            (
                f.relative_path.trim(),
                f.size_bytes,
                f.sha256.trim().to_ascii_lowercase(),
            )
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(b.0));

    for (rel, size, sha) in files {
        let size_str = size.to_string();
        push_field(&mut out, b"file_path", rel.as_bytes());
        push_field(&mut out, b"file_size", size_str.as_bytes());
        push_field(&mut out, b"file_sha256", sha.as_bytes());
    }

    out
}

/// Derives the lowercase hex Ed25519 verifying key (`64` chars) from a 32-byte secret seed.
pub fn verifying_key_hex_from_seed(seed: &[u8; 32]) -> String {
    let signing_key = SigningKey::from_bytes(seed);
    let verifying_key = signing_key.verifying_key();
    hex::encode(verifying_key.as_bytes())
}

/// Signs `manifest` deterministically with `signing_seed`, attaching `signer_key_id` and
/// `signature_hex` while returning the corresponding 32-byte public key in lowercase hex.
pub fn sign_manifest_with_seed(
    manifest: &mut ModelPackageManifest,
    key_id: &str,
    signing_seed: &[u8; 32],
) -> DocIntelResult<String> {
    validate_safe_segment("key_id", key_id)?;
    let signing_key = SigningKey::from_bytes(signing_seed);
    manifest.signer_key_id = Some(key_id.trim().to_string());
    let payload = canonical_manifest_signing_bytes(manifest);
    let sig: Signature = signing_key.sign(&payload);
    manifest.signature_hex = Some(hex::encode(sig.to_bytes()));
    Ok(hex::encode(signing_key.verifying_key().as_bytes()))
}

fn parse_verifying_key_hex(key_id: &str, pub_hex: &str) -> DocIntelResult<VerifyingKey> {
    let bytes = hex::decode(pub_hex.trim()).map_err(|_| DocIntelError::ModelIntegrityFailed {
        model_id: key_id.to_string(),
        reason: "malformed Ed25519 public key hex".to_string(),
    })?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| DocIntelError::ModelIntegrityFailed {
            model_id: key_id.to_string(),
            reason: "Ed25519 public key must be exactly 32 bytes".to_string(),
        })?;
    VerifyingKey::from_bytes(&arr).map_err(|_| DocIntelError::ModelIntegrityFailed {
        model_id: key_id.to_string(),
        reason: "invalid Ed25519 public key curve point".to_string(),
    })
}

fn parse_signature_hex(package_id: &str, sig_hex: &str) -> DocIntelResult<Signature> {
    let bytes = hex::decode(sig_hex.trim()).map_err(|_| DocIntelError::ModelIntegrityFailed {
        model_id: package_id.to_string(),
        reason: "malformed Ed25519 signature hex".to_string(),
    })?;
    let arr: [u8; 64] = bytes
        .try_into()
        .map_err(|_| DocIntelError::ModelIntegrityFailed {
            model_id: package_id.to_string(),
            reason: "Ed25519 signature must be exactly 64 bytes".to_string(),
        })?;
    Ok(Signature::from_bytes(&arr))
}

const fn kind_slug(kind: ModelPackageKind) -> &'static str {
    match kind {
        ModelPackageKind::OcrBundle => "ocr_bundle",
        ModelPackageKind::LanguagePack => "language_pack",
        ModelPackageKind::LayoutOrTable => "layout_or_table",
        ModelPackageKind::Summarization => "summarization",
        ModelPackageKind::AppUpdate => "app_update",
    }
}

const fn tier_slug(tier: ModelPackageTier) -> &'static str {
    match tier {
        ModelPackageTier::Tiny => "tiny",
        ModelPackageTier::Standard => "standard",
        ModelPackageTier::Accurate => "accurate",
    }
}

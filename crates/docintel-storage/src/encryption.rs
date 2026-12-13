//! At-rest AES-256-GCM encryption, zeroizing keys, and OS secure key storage abstractions.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload};
use aes_gcm::{AeadCore, Aes256Gcm, Nonce};
use docintel_types::{DocIntelError, DocIntelResult, ResourceLimits};
use tempfile::NamedTempFile;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::db::LocalDatabase;
use crate::temp::{ScopedTempDir, TempWorkspaceManager};

const SEALED_MAGIC: &[u8; 16] = b"DOCINTEL_ENC_V1\0";
const NONCE_LEN: usize = 12;
const DEFAULT_DB_AAD: &[u8] = b"docintel-sqlite-v1";

/// 256-bit database encryption key zeroized automatically on drop and redacted in `Debug`.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DatabaseCipherKey {
    bytes: [u8; 32],
}

impl DatabaseCipherKey {
    /// Generates a fresh 256-bit key from the operating system's CSPRNG.
    pub fn generate() -> Self {
        let key = Aes256Gcm::generate_key(OsRng);
        let mut bytes = [0_u8; 32];
        bytes.copy_from_slice(&key);
        Self { bytes }
    }

    /// Constructs a key from raw 32-byte key material.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self { bytes }
    }

    /// Decodes a 64-character hex string into a 256-bit key.
    pub fn from_hex(hex_str: &str) -> DocIntelResult<Self> {
        let decoded = hex::decode(hex_str).map_err(|_| {
            DocIntelError::invalid_input("INVALID_CIPHER_KEY", "cipher key must be valid hex")
        })?;
        if decoded.len() != 32 {
            return Err(DocIntelError::invalid_input(
                "INVALID_CIPHER_KEY_LEN",
                "cipher key must decode to exactly 32 bytes",
            ));
        }
        let mut bytes = [0_u8; 32];
        bytes.copy_from_slice(&decoded);
        Ok(Self { bytes })
    }

    /// Returns a zeroizing raw SQLCipher hex literal (`x'<64-hex>'`).
    pub fn to_sqlcipher_hex_literal(&self) -> Zeroizing<String> {
        let hex_key = Zeroizing::new(hex::encode(self.bytes));
        Zeroizing::new(format!("x'{}'", *hex_key))
    }

    /// Exposes the 32-byte key slice safely without cloning outside caller scope.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.bytes
    }
}

impl fmt::Debug for DatabaseCipherKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DatabaseCipherKey([REDACTED])")
    }
}

/// Trait abstracting OS secure key storage (Keychain / Keystore / DPAPI / Secret Service).
pub trait SecureKeyProvider: Send + Sync {
    /// Loads the existing 256-bit key for `alias`, or creates and persists a new one.
    fn load_or_create_key(&self, alias: &str) -> DocIntelResult<DatabaseCipherKey>;

    /// Rotates and stores a new 256-bit key for `alias`.
    fn rotate_key(&self, alias: &str) -> DocIntelResult<DatabaseCipherKey>;

    /// Deletes the stored key for `alias`; returns `true` if a key was present.
    fn delete_key(&self, alias: &str) -> DocIntelResult<bool>;
}

/// Thread-safe in-memory [`SecureKeyProvider`] for isolated tests and ephemeral sessions.
#[derive(Debug, Default)]
pub struct InMemoryKeyStore {
    keys: Mutex<HashMap<String, DatabaseCipherKey>>,
}

impl InMemoryKeyStore {
    /// Creates an empty in-memory key store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecureKeyProvider for InMemoryKeyStore {
    fn load_or_create_key(&self, alias: &str) -> DocIntelResult<DatabaseCipherKey> {
        if alias.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_KEY_ALIAS",
                "key alias must not be empty",
            ));
        }
        let mut guard = self
            .keys
            .lock()
            .map_err(|_| DocIntelError::StorageFailure {
                code: "KEYSTORE_LOCK_POISONED".to_string(),
                detail: "in-memory key store lock poisoned".to_string(),
            })?;
        if let Some(existing) = guard.get(alias) {
            return Ok(existing.clone());
        }
        let generated = DatabaseCipherKey::generate();
        guard.insert(alias.to_string(), generated.clone());
        Ok(generated)
    }

    fn rotate_key(&self, alias: &str) -> DocIntelResult<DatabaseCipherKey> {
        if alias.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_KEY_ALIAS",
                "key alias must not be empty",
            ));
        }
        let mut guard = self
            .keys
            .lock()
            .map_err(|_| DocIntelError::StorageFailure {
                code: "KEYSTORE_LOCK_POISONED".to_string(),
                detail: "in-memory key store lock poisoned".to_string(),
            })?;
        let rotated = DatabaseCipherKey::generate();
        guard.insert(alias.to_string(), rotated.clone());
        Ok(rotated)
    }

    fn delete_key(&self, alias: &str) -> DocIntelResult<bool> {
        let mut guard = self
            .keys
            .lock()
            .map_err(|_| DocIntelError::StorageFailure {
                code: "KEYSTORE_LOCK_POISONED".to_string(),
                detail: "in-memory key store lock poisoned".to_string(),
            })?;
        Ok(guard.remove(alias).is_some())
    }
}

/// Encrypts `plaintext` with AES-256-GCM using a fresh 96-bit OS-random nonce and domain AAD.
pub fn seal_bytes(
    key: &DatabaseCipherKey,
    plaintext: &[u8],
    aad: &[u8],
) -> DocIntelResult<Vec<u8>> {
    let cipher = Aes256Gcm::new(key.as_bytes().into());
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| DocIntelError::StorageFailure {
            code: "ENCRYPT_FAILED".to_string(),
            detail: "AES-256-GCM encryption failed".to_string(),
        })?;

    let mut out = Vec::with_capacity(SEALED_MAGIC.len() + NONCE_LEN + ciphertext.len());
    out.extend_from_slice(SEALED_MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Decrypts and authenticates bytes sealed with [`seal_bytes`], rejecting wrong keys or tampering.
pub fn unseal_bytes(key: &DatabaseCipherKey, sealed: &[u8], aad: &[u8]) -> DocIntelResult<Vec<u8>> {
    let header_len = SEALED_MAGIC.len() + NONCE_LEN;
    if sealed.len() <= header_len || &sealed[..SEALED_MAGIC.len()] != SEALED_MAGIC {
        return Err(DocIntelError::StorageFailure {
            code: "SEALED_HEADER_INVALID".to_string(),
            detail: "encrypted payload missing valid DOCINTEL_ENC_V1 header".to_string(),
        });
    }

    let nonce = Nonce::from_slice(&sealed[SEALED_MAGIC.len()..header_len]);
    let ciphertext = &sealed[header_len..];
    let cipher = Aes256Gcm::new(key.as_bytes().into());
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| DocIntelError::StorageFailure {
            code: "DECRYPT_AUTH_FAILED".to_string(),
            detail: "decryption failed: invalid key, corrupted ciphertext, or AAD mismatch"
                .to_string(),
        })
}

/// Pure-Rust AES-256-GCM sealed SQLite vault providing authenticated encryption at rest.
pub struct SealedDatabaseSession {
    db: LocalDatabase,
    sealed_path: std::path::PathBuf,
    temp_dir: ScopedTempDir,
    plain_temp_path: std::path::PathBuf,
}

impl SealedDatabaseSession {
    /// Opens an existing encrypted vault or initializes a fresh encrypted SQLite database.
    pub fn open_or_create(
        sealed_path: &Path,
        key: &DatabaseCipherKey,
        temp_manager: &TempWorkspaceManager,
        limits: &ResourceLimits,
    ) -> DocIntelResult<Self> {
        let temp_dir = temp_manager.create_workspace("sealed_db")?;
        let plain_temp_path = temp_dir.path().join("vault.sqlite");

        if sealed_path.exists() {
            let meta = fs::metadata(sealed_path).map_err(|err| DocIntelError::IoFailure {
                code: format!("SEALED_DB_STAT_{:?}", err.kind()),
            })?;
            if meta.len() > limits.max_pdf_file_bytes {
                return Err(DocIntelError::limit_exceeded(
                    "max_pdf_file_bytes",
                    meta.len(),
                    limits.max_pdf_file_bytes,
                ));
            }
            let sealed_bytes = fs::read(sealed_path).map_err(|err| DocIntelError::IoFailure {
                code: format!("SEALED_DB_READ_{:?}", err.kind()),
            })?;
            let plaintext = Zeroizing::new(unseal_bytes(key, &sealed_bytes, DEFAULT_DB_AAD)?);
            fs::write(&plain_temp_path, &*plaintext).map_err(|err| DocIntelError::IoFailure {
                code: format!("SEALED_DB_STAGE_{:?}", err.kind()),
            })?;
        }

        let db = LocalDatabase::open(&plain_temp_path)?;
        Ok(Self {
            db,
            sealed_path: sealed_path.to_path_buf(),
            temp_dir,
            plain_temp_path,
        })
    }

    /// Returns a reference to the underlying [`LocalDatabase`].
    pub fn db(&self) -> &LocalDatabase {
        &self.db
    }

    /// Returns a mutable reference to the underlying [`LocalDatabase`].
    pub fn db_mut(&mut self) -> &mut LocalDatabase {
        &mut self.db
    }

    /// Flushes WAL changes, re-seals the SQLite database atomically with `key`, and cleans up temp storage.
    pub fn commit_and_close(self, key: &DatabaseCipherKey) -> DocIntelResult<()> {
        self.db.checkpoint_wal_truncate()?;
        let sealed_path = self.sealed_path;
        let plain_temp_path = self.plain_temp_path;
        let temp_dir = self.temp_dir;
        drop(self.db);

        let plain_bytes =
            Zeroizing::new(
                fs::read(&plain_temp_path).map_err(|err| DocIntelError::IoFailure {
                    code: format!("SEALED_DB_READ_PLAIN_{:?}", err.kind()),
                })?,
            );
        let sealed_bytes = seal_bytes(key, &plain_bytes, DEFAULT_DB_AAD)?;
        write_atomic(&sealed_path, &sealed_bytes)?;

        temp_dir.close()?;
        Ok(())
    }

    /// Re-encrypts an existing sealed vault file from `old_key` to `new_key` atomically.
    pub fn rekey_file(
        sealed_path: &Path,
        old_key: &DatabaseCipherKey,
        new_key: &DatabaseCipherKey,
    ) -> DocIntelResult<()> {
        let sealed_bytes = fs::read(sealed_path).map_err(|err| DocIntelError::IoFailure {
            code: format!("REKEY_READ_{:?}", err.kind()),
        })?;
        let plaintext = Zeroizing::new(unseal_bytes(old_key, &sealed_bytes, DEFAULT_DB_AAD)?);
        let re_sealed = seal_bytes(new_key, &plaintext, DEFAULT_DB_AAD)?;
        write_atomic(sealed_path, &re_sealed)
    }
}

fn write_atomic(target: &Path, bytes: &[u8]) -> DocIntelResult<()> {
    let parent = target.parent().ok_or_else(|| {
        DocIntelError::invalid_input("INVALID_TARGET_PATH", "target path must have a parent")
    })?;
    fs::create_dir_all(parent).map_err(|err| DocIntelError::IoFailure {
        code: format!("ATOMIC_MKDIR_{:?}", err.kind()),
    })?;
    let mut temp = NamedTempFile::new_in(parent).map_err(|err| DocIntelError::IoFailure {
        code: format!("ATOMIC_TEMP_{:?}", err.kind()),
    })?;
    temp.write_all(bytes)
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("ATOMIC_WRITE_{:?}", err.kind()),
        })?;
    temp.as_file()
        .sync_all()
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("ATOMIC_SYNC_{:?}", err.kind()),
        })?;
    temp.persist(target)
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("ATOMIC_PERSIST_{:?}", err.error.kind()),
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_types::DocumentId;
    use tempfile::TempDir;

    use crate::db::DocumentRecord;

    #[test]
    fn cipher_key_redacts_debug_and_validates_hex() {
        let key = DatabaseCipherKey::generate();
        assert_eq!(format!("{key:?}"), "DatabaseCipherKey([REDACTED])");
        let literal = key.to_sqlcipher_hex_literal();
        assert!(literal.starts_with("x'"));
        assert_eq!(literal.len(), 67);

        let hex_only = &literal[2..66];
        let parsed = DatabaseCipherKey::from_hex(hex_only);
        assert!(parsed.is_ok());
        if let Ok(restored) = parsed {
            assert_eq!(restored.as_bytes(), key.as_bytes());
        }

        assert!(DatabaseCipherKey::from_hex("not-hex").is_err());
        assert!(DatabaseCipherKey::from_hex("abcd").is_err());
    }

    #[test]
    fn in_memory_key_provider_creates_rotates_and_deletes_keys() {
        let store = InMemoryKeyStore::new();
        assert!(store.load_or_create_key("  ").is_err());

        let k1 = store.load_or_create_key("main_db");
        let k1_again = store.load_or_create_key("main_db");
        assert!(k1.is_ok() && k1_again.is_ok());
        if let (Ok(a), Ok(b)) = (&k1, &k1_again) {
            assert_eq!(a.as_bytes(), b.as_bytes());
        }

        let k2 = store.rotate_key("main_db");
        assert!(k2.is_ok());
        if let (Ok(old_k), Ok(new_k)) = (k1, k2) {
            assert_ne!(old_k.as_bytes(), new_k.as_bytes());
        }

        assert_eq!(store.delete_key("main_db"), Ok(true));
        assert_eq!(store.delete_key("main_db"), Ok(false));
    }

    #[test]
    fn sealed_vault_encrypts_sqlite_rejects_wrong_key_and_supports_rekey() {
        let root = TempDir::new();
        assert!(root.is_ok());
        let Ok(root) = root else {
            return;
        };

        let temp_mgr = TempWorkspaceManager::new(root.path().join("tmp"));
        assert!(temp_mgr.is_ok());
        let Ok(temp_mgr) = temp_mgr else {
            return;
        };

        let sealed_path = root.path().join("vault/docintel.db.enc");
        let limits = ResourceLimits::mobile_default();
        let store = InMemoryKeyStore::new();
        let key_v1 = store.load_or_create_key("db_vault");
        assert!(key_v1.is_ok());
        let Ok(key_v1) = key_v1 else {
            return;
        };

        // 1. Create sealed encrypted DB and persist a document + setting
        {
            let session =
                SealedDatabaseSession::open_or_create(&sealed_path, &key_v1, &temp_mgr, &limits);
            assert!(session.is_ok());
            if let Ok(s) = session {
                assert!(s
                    .db()
                    .upsert_document(&DocumentRecord {
                        id: DocumentId("enc-doc-1".to_string()),
                        title: "Encrypted Ledger".to_string(),
                        source_hash_sha256: "c".repeat(64),
                        blob_path: format!("sha256/cc/{}.blob", "c".repeat(64)),
                        page_count: 3,
                        mime_type: "application/pdf".to_string(),
                        created_at: 100,
                        updated_at: 200,
                        tags_json: "[]".to_string(),
                    })
                    .is_ok());
                assert!(s.db().set_setting("vault_mode", "aead", 200).is_ok());
                assert!(s.commit_and_close(&key_v1).is_ok());
            }
        }

        // 2. Verify on-disk file is encrypted (does NOT start with plaintext SQLite header)
        let raw_on_disk = fs::read(&sealed_path);
        assert!(raw_on_disk.is_ok());
        if let Ok(bytes) = raw_on_disk {
            assert!(bytes.starts_with(SEALED_MAGIC));
            assert!(!bytes.starts_with(b"SQLite format 3"));
        }

        // 3. Verify wrong key is strictly rejected
        let wrong_key = DatabaseCipherKey::generate();
        let wrong_open =
            SealedDatabaseSession::open_or_create(&sealed_path, &wrong_key, &temp_mgr, &limits);
        assert!(matches!(
            wrong_open,
            Err(DocIntelError::StorageFailure { code, .. }) if code == "DECRYPT_AUTH_FAILED"
        ));

        // 4. Rotate key (rekey) and verify old key fails while new key succeeds
        let key_v2 = store.rotate_key("db_vault");
        assert!(key_v2.is_ok());
        let Ok(key_v2) = key_v2 else {
            return;
        };
        assert!(SealedDatabaseSession::rekey_file(&sealed_path, &key_v1, &key_v2).is_ok());
        assert!(
            SealedDatabaseSession::open_or_create(&sealed_path, &key_v1, &temp_mgr, &limits)
                .is_err()
        );

        let reopened =
            SealedDatabaseSession::open_or_create(&sealed_path, &key_v2, &temp_mgr, &limits);
        assert!(reopened.is_ok());
        if let Ok(s) = reopened {
            assert_eq!(
                s.db().get_setting("vault_mode"),
                Ok(Some("aead".to_string()))
            );
            let doc = s.db().get_document(&DocumentId("enc-doc-1".to_string()));
            assert!(matches!(doc, Ok(Some(rec)) if rec.title == "Encrypted Ledger"));
            assert!(s.commit_and_close(&key_v2).is_ok());
        }
    }
}

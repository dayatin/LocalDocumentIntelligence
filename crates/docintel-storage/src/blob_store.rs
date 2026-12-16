//! Content-addressed local blob store with SHA-256 verification and atomic writes.

use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use docintel_types::{DocIntelError, DocIntelResult, ResourceLimits};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

static BLOB_PERSIST_MUTEX: Mutex<()> = Mutex::new(());

/// Metadata returned when storing or inspecting a content-addressed blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRef {
    /// Lowercase hex SHA-256 digest (`64` characters).
    pub sha256: String,
    /// Relative path inside the blob store (`sha256/<prefix2>/<sha256>.blob`).
    pub relative_path: String,
    /// Byte length of the stored blob.
    pub size_bytes: u64,
}

/// Local SHA-256 content-addressed binary store rooted inside an app-private directory.
#[derive(Debug, Clone)]
pub struct BlobStore {
    root_dir: PathBuf,
}

impl BlobStore {
    /// Initializes a [`BlobStore`] at `root_dir`, creating the `sha256` directory tree if needed.
    pub fn open(root_dir: impl Into<PathBuf>) -> DocIntelResult<Self> {
        let root_dir = root_dir.into();
        fs::create_dir_all(root_dir.join("sha256")).map_err(|err| DocIntelError::IoFailure {
            code: format!("BLOB_STORE_INIT_{:?}", err.kind()),
        })?;
        Ok(Self { root_dir })
    }

    /// Computes SHA-256, deduplicates if already present, and writes bytes atomically.
    pub fn put_bytes(&self, bytes: &[u8], limits: &ResourceLimits) -> DocIntelResult<BlobRef> {
        let size_bytes = u64::try_from(bytes.len()).map_err(|_| {
            DocIntelError::limit_exceeded("max_pdf_file_bytes", u64::MAX, limits.max_pdf_file_bytes)
        })?;
        if size_bytes > limits.max_pdf_file_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_pdf_file_bytes",
                size_bytes,
                limits.max_pdf_file_bytes,
            ));
        }

        let digest = sha256_hex(bytes);
        let rel = relative_blob_path(&digest)?;
        let abs = self.root_dir.join(&rel);

        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent).map_err(|err| DocIntelError::IoFailure {
                code: format!("BLOB_MKDIR_{:?}", err.kind()),
            })?;

            // Deduplicate via streaming SHA-256 so existing large blobs never duplicate RAM.
            if abs.exists() && sha256_file(&abs).is_ok_and(|existing| existing == digest) {
                return Ok(BlobRef {
                    sha256: digest,
                    relative_path: rel,
                    size_bytes,
                });
            }

            let mut temp =
                NamedTempFile::new_in(parent).map_err(|err| DocIntelError::IoFailure {
                    code: format!("BLOB_TEMP_CREATE_{:?}", err.kind()),
                })?;
            temp.write_all(bytes)
                .map_err(|err| DocIntelError::IoFailure {
                    code: format!("BLOB_TEMP_WRITE_{:?}", err.kind()),
                })?;
            temp.as_file()
                .sync_all()
                .map_err(|err| DocIntelError::IoFailure {
                    code: format!("BLOB_TEMP_SYNC_{:?}", err.kind()),
                })?;
            let _persist_guard = BLOB_PERSIST_MUTEX.lock();
            if abs.exists() && sha256_file(&abs).is_ok_and(|existing| existing == digest) {
                return Ok(BlobRef {
                    sha256: digest,
                    relative_path: rel,
                    size_bytes,
                });
            }
            if let Err(err) = temp.persist(&abs) {
                if abs.exists() && sha256_file(&abs).is_ok_and(|existing| existing == digest) {
                    return Ok(BlobRef {
                        sha256: digest,
                        relative_path: rel,
                        size_bytes,
                    });
                }
                return Err(DocIntelError::IoFailure {
                    code: format!("BLOB_PERSIST_{:?}", err.error.kind()),
                });
            }
        }

        Ok(BlobRef {
            sha256: digest,
            relative_path: rel,
            size_bytes,
        })
    }

    /// Reads and cryptographically verifies a blob by its lowercase 64-char SHA-256 digest.
    pub fn get_bytes(&self, digest: &str, limits: &ResourceLimits) -> DocIntelResult<Vec<u8>> {
        let rel = relative_blob_path(digest)?;
        let abs = self.root_dir.join(rel);
        let meta = fs::metadata(&abs).map_err(|err| DocIntelError::IoFailure {
            code: format!("BLOB_STAT_{:?}", err.kind()),
        })?;
        if meta.len() > limits.max_pdf_file_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_pdf_file_bytes",
                meta.len(),
                limits.max_pdf_file_bytes,
            ));
        }

        let bytes = fs::read(&abs).map_err(|err| DocIntelError::IoFailure {
            code: format!("BLOB_READ_{:?}", err.kind()),
        })?;
        if sha256_hex(&bytes) != digest {
            return Err(DocIntelError::StorageFailure {
                code: "BLOB_CHECKSUM_MISMATCH".to_string(),
                detail: "stored blob failed SHA-256 integrity verification".to_string(),
            });
        }
        Ok(bytes)
    }

    /// Returns `true` if a blob with the given valid SHA-256 digest exists.
    pub fn exists(&self, digest: &str) -> DocIntelResult<bool> {
        let rel = relative_blob_path(digest)?;
        Ok(self.root_dir.join(rel).exists())
    }

    /// Deletes a blob by SHA-256 digest; returns `true` if the file existed.
    pub fn delete(&self, digest: &str) -> DocIntelResult<bool> {
        let rel = relative_blob_path(digest)?;
        let abs = self.root_dir.join(rel);
        if !abs.exists() {
            return Ok(false);
        }
        fs::remove_file(&abs).map_err(|err| DocIntelError::IoFailure {
            code: format!("BLOB_DELETE_{:?}", err.kind()),
        })?;
        Ok(true)
    }

    /// Returns the blob store root path.
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }
}

/// Computes lowercase hex SHA-256 digest for arbitrary bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Computes lowercase hex SHA-256 digest by streaming `path` with a bounded 64 KiB buffer.
pub fn sha256_file(path: &Path) -> DocIntelResult<String> {
    let file = File::open(path).map_err(|err| DocIntelError::IoFailure {
        code: format!("BLOB_OPEN_HASH_{:?}", err.kind()),
    })?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| DocIntelError::IoFailure {
                code: format!("BLOB_READ_HASH_{:?}", err.kind()),
            })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn relative_blob_path(digest: &str) -> DocIntelResult<String> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_BLOB_DIGEST",
            "blob digest must be 64 lowercase hexadecimal characters",
        ));
    }
    let prefix = &digest[..2];
    let rel = format!("sha256/{prefix}/{digest}.blob");
    ResourceLimits::validate_safe_relative_path(&rel)?;
    Ok(rel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn blob_store_deduplicates_verifies_and_rejects_tamper() {
        let tmp = TempDir::new();
        assert!(tmp.is_ok());
        let Ok(root) = tmp else {
            return;
        };

        let store = BlobStore::open(root.path());
        assert!(store.is_ok());
        let Ok(store) = store else {
            return;
        };

        let limits = ResourceLimits::mobile_default();
        let payload = b"local-first-document-intelligence-blob";
        let first = store.put_bytes(payload, &limits);
        assert!(first.is_ok());
        let Ok(blob_ref) = first else {
            return;
        };

        assert_eq!(blob_ref.size_bytes, payload.len() as u64);
        assert_eq!(store.exists(&blob_ref.sha256), Ok(true));

        // Putting identical bytes deduplicates cleanly
        let second = store.put_bytes(payload, &limits);
        assert_eq!(second, Ok(blob_ref.clone()));

        // Reading back verifies integrity
        let loaded = store.get_bytes(&blob_ref.sha256, &limits);
        assert_eq!(loaded, Ok(payload.to_vec()));

        // Invalid / traversal digest rejected before touching disk
        assert!(store.get_bytes("../etc/passwd", &limits).is_err());

        // Tampered blob on disk is detected on read
        let blob_file = store.root_dir().join(&blob_ref.relative_path);
        assert!(fs::write(&blob_file, b"corrupted").is_ok());
        assert!(matches!(
            store.get_bytes(&blob_ref.sha256, &limits),
            Err(DocIntelError::StorageFailure { code, .. }) if code == "BLOB_CHECKSUM_MISMATCH"
        ));

        assert_eq!(store.delete(&blob_ref.sha256), Ok(true));
        assert_eq!(store.exists(&blob_ref.sha256), Ok(false));
    }
}

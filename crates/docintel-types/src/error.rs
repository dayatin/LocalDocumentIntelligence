//! Canonical redacted error taxonomy for all `docintel-*` crates.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Convenience result alias for all workspace crates.
pub type DocIntelResult<T> = Result<T, DocIntelError>;

/// Canonical typed error enum across all processing, storage, model, and FFI boundaries.
///
/// Security invariant: Error variants and `Display` messages MUST NEVER embed
/// raw document text, user filenames, or unredacted filesystem paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
pub enum DocIntelError {
    /// Untrusted input failed validation (malformed header, unsupported format, path traversal).
    #[error("invalid input [{code}]: {detail}")]
    InvalidInput {
        /// Stable machine-readable error code.
        code: String,
        /// Redacted diagnostic summary (no user paths or document text).
        detail: String,
    },

    /// Untrusted input or job exceeded configured `ResourceLimits`.
    #[error("resource limit exceeded for '{limit_name}': actual={actual}, max={max}")]
    ResourceLimitExceeded {
        /// Name of the exceeded resource limit.
        limit_name: String,
        /// Measured or declared input value.
        actual: u64,
        /// Configured upper bound.
        max: u64,
    },

    /// Cooperative cancellation was triggered via `CancelToken`.
    #[error("job '{job_id}' was cancelled")]
    Cancelled {
        /// Identifier of the cancelled job.
        job_id: String,
    },

    /// Requested local AI or OCR model is not installed in the local registry.
    #[error("required model '{model_id}' is not installed locally")]
    ModelUnavailable {
        /// Model registry identifier.
        model_id: String,
    },

    /// Model or update artifact failed Ed25519 signature or SHA-256 checksum verification.
    #[error("model integrity verification failed for '{model_id}': {reason}")]
    ModelIntegrityFailed {
        /// Model registry identifier.
        model_id: String,
        /// Verification failure reason.
        reason: String,
    },

    /// Underlying local engine (PDFium, ONNX Runtime, OCR, image, reconstruct) failed.
    #[error("engine failure in {subsystem} [{code}]: {detail}")]
    EngineFailure {
        /// Subsystem name (e.g. `pdf`, `image`, `ocr`, `ai`, `reconstruct`).
        subsystem: String,
        /// Stable machine-readable code.
        code: String,
        /// Redacted technical detail.
        detail: String,
    },

    /// Local SQLite / SQLCipher or content-addressed blob store error.
    #[error("storage failure [{code}]: {detail}")]
    StorageFailure {
        /// Stable machine-readable code.
        code: String,
        /// Redacted diagnostic detail.
        detail: String,
    },

    /// Redacted local filesystem I/O failure (paths omitted for privacy).
    #[error("local I/O failure [{code}]")]
    IoFailure {
        /// Stable machine-readable error code or OS error kind.
        code: String,
    },
}

impl DocIntelError {
    /// Constructs an [`DocIntelError::InvalidInput`] error.
    pub fn invalid_input(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::InvalidInput {
            code: code.into(),
            detail: detail.into(),
        }
    }

    /// Constructs a [`DocIntelError::ResourceLimitExceeded`] error.
    pub fn limit_exceeded(limit_name: impl Into<String>, actual: u64, max: u64) -> Self {
        Self::ResourceLimitExceeded {
            limit_name: limit_name.into(),
            actual,
            max,
        }
    }

    /// Returns `true` if this error represents cooperative cancellation.
    pub const fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_variants_format_and_serialize_cleanly() {
        let err = DocIntelError::limit_exceeded("max_image_total_pixels", 200_000_000, 50_000_000);
        assert!(!err.is_cancelled());
        assert_eq!(
            err.to_string(),
            "resource limit exceeded for 'max_image_total_pixels': actual=200000000, max=50000000"
        );

        let cancelled = DocIntelError::Cancelled {
            job_id: "job-42".to_string(),
        };
        assert!(cancelled.is_cancelled());
        assert_eq!(cancelled.to_string(), "job 'job-42' was cancelled");

        let invalid = DocIntelError::invalid_input("PATH_TRAVERSAL", "parent segment forbidden");
        assert_eq!(
            invalid.to_string(),
            "invalid input [PATH_TRAVERSAL]: parent segment forbidden"
        );

        let json = serde_json::to_string(&err);
        assert!(json.is_ok());
        if let Ok(serialized) = json {
            let decoded: Result<DocIntelError, _> = serde_json::from_str(&serialized);
            assert_eq!(decoded.ok(), Some(err));
        }
    }
}

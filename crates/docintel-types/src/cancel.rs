//! Cooperative, lock-free task cancellation token shared across worker threads and FFI.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use crate::error::{DocIntelError, DocIntelResult};

/// Cooperative cancellation handle backed by `Arc<AtomicBool>`.
///
/// Cloning a `CancelToken` produces a handle to the same underlying cancellation flag.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    /// Creates a new non-cancelled token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Signals cancellation to all clones of this token.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// Returns `true` if cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Returns `Err(DocIntelError::Cancelled { .. })` if cancellation has been requested.
    pub fn check(&self, job_id: &str) -> DocIntelResult<()> {
        if self.is_cancelled() {
            return Err(DocIntelError::Cancelled {
                job_id: job_id.to_string(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_propagates_across_clones() {
        let root = CancelToken::new();
        let worker_handle = root.clone();

        assert!(!root.is_cancelled());
        assert!(worker_handle.check("job-1").is_ok());

        root.cancel();

        assert!(root.is_cancelled());
        assert!(worker_handle.is_cancelled());
        assert_eq!(
            worker_handle.check("job-1"),
            Err(DocIntelError::Cancelled {
                job_id: "job-1".to_string()
            })
        );
    }
}

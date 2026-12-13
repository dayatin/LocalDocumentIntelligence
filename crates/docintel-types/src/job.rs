//! Asynchronous job identifiers and progress events streamed over `docintel-ffi`.

use serde::{Deserialize, Serialize};

use crate::error::DocIntelError;
use crate::ir::PageIndex;

/// Unique identifier for a local background processing job.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JobId(pub String);

/// Progress and lifecycle events emitted by `docintel-core` and streamed via `docintel-ffi`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobEvent {
    /// Job execution started with an expected total step count.
    Started {
        /// Job identifier.
        job_id: JobId,
        /// Total planned steps (e.g. pages or pipeline stages).
        total_steps: u32,
    },
    /// Incremental progress update.
    Progress {
        /// Job identifier.
        job_id: JobId,
        /// Completed steps so far.
        completed_steps: u32,
        /// Total planned steps.
        total_steps: u32,
        /// Redacted human-readable stage label (e.g. `restoring`, `ocr`).
        stage_label: String,
        /// Optional active page index.
        page_index: Option<PageIndex>,
    },
    /// Non-fatal warning encountered during processing.
    Warning {
        /// Job identifier.
        job_id: JobId,
        /// Machine-readable warning code.
        code: String,
        /// Optional page where warning occurred.
        page_index: Option<PageIndex>,
    },
    /// Job completed successfully with an opaque local output reference.
    Completed {
        /// Job identifier.
        job_id: JobId,
        /// Opaque local output ID (e.g. blob or document ID).
        output_ref: String,
    },
    /// Job terminated with a typed redacted error.
    Failed {
        /// Job identifier.
        job_id: JobId,
        /// Typed error.
        error: DocIntelError,
    },
    /// Job stopped cleanly due to cooperative cancellation.
    Cancelled {
        /// Job identifier.
        job_id: JobId,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_events_round_trip_through_json() {
        let event = JobEvent::Progress {
            job_id: JobId("job-7".to_string()),
            completed_steps: 3,
            total_steps: 10,
            stage_label: "ocr".to_string(),
            page_index: Some(PageIndex(2)),
        };
        let encoded = serde_json::to_string(&event);
        assert!(encoded.is_ok());
        if let Ok(json) = encoded {
            let decoded: Result<JobEvent, _> = serde_json::from_str(&json);
            assert_eq!(decoded.ok(), Some(event));
        }
    }
}

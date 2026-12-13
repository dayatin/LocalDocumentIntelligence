//! Public `flutter_rust_bridge` v2 API surface for `docintel-ffi`.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use docintel_types::{CancelToken, DeviceTier, DocIntelError, ResourceLimits};

use crate::frb_generated::StreamSink;
use crate::guard::ffi_boundary;

static ACTIVE_JOBS: LazyLock<Mutex<HashMap<String, CancelToken>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct JobRegistrationGuard {
    job_id: String,
}

impl JobRegistrationGuard {
    fn register(job_id: &str) -> Result<(Self, CancelToken), DocIntelError> {
        let mut guard = ACTIVE_JOBS
            .lock()
            .map_err(|_| DocIntelError::EngineFailure {
                subsystem: "ffi".to_string(),
                code: "JOB_REGISTRY_POISONED".to_string(),
                detail: "active job registry lock poisoned".to_string(),
            })?;
        if guard.contains_key(job_id) {
            return Err(DocIntelError::invalid_input(
                "DUPLICATE_JOB_ID",
                "a job with this identifier is already active",
            ));
        }
        let token = CancelToken::new();
        guard.insert(job_id.to_string(), token.clone());
        Ok((
            Self {
                job_id: job_id.to_string(),
            },
            token,
        ))
    }
}

impl Drop for JobRegistrationGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = ACTIVE_JOBS.lock() {
            guard.remove(&self.job_id);
        }
    }
}

/// FFI-safe subsystem topology record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiSubsystemInfo {
    /// Cargo crate name.
    pub name: String,
    /// Crate version.
    pub version: String,
    /// Whether this crate is allowed opt-in network dependencies (`true` only for `docintel-models`).
    pub network_permitted: bool,
}

/// FFI-safe device hardware tier selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiDeviceTier {
    /// Tier A: Low-resource mobile (<= 450 MB RSS).
    LowResourceMobile,
    /// Tier B: Standard mobile or laptop (<= 900 MB mobile / 1.5 GB laptop).
    StandardMobileOrLaptop,
    /// Tier C: High-spec desktop (<= 3.0 GB RSS).
    HighSpecDesktop,
}

impl From<FfiDeviceTier> for DeviceTier {
    fn from(value: FfiDeviceTier) -> Self {
        match value {
            FfiDeviceTier::LowResourceMobile => Self::LowResourceMobile,
            FfiDeviceTier::StandardMobileOrLaptop => Self::StandardMobileOrLaptop,
            FfiDeviceTier::HighSpecDesktop => Self::HighSpecDesktop,
        }
    }
}

/// FFI-safe anti-DoS resource limits snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiResourceLimits {
    /// Maximum allowed width or height in pixels.
    pub max_image_dimension_px: u32,
    /// Maximum allowed total pixels (`width * height`).
    pub max_image_total_pixels: u64,
    /// Maximum uncompressed archive bytes.
    pub max_archive_uncompressed_bytes: u64,
    /// Maximum archive compression ratio.
    pub max_archive_compression_ratio: u32,
    /// Maximum PDF input file size in bytes.
    pub max_pdf_file_bytes: u64,
    /// Maximum PDF pages per batch.
    pub max_pdf_pages_per_batch: u32,
    /// Maximum PDF object nesting depth.
    pub max_pdf_object_nesting_depth: u32,
    /// Maximum temporary working disk space in bytes.
    pub max_temp_disk_bytes: u64,
}

impl From<ResourceLimits> for FfiResourceLimits {
    fn from(value: ResourceLimits) -> Self {
        Self {
            max_image_dimension_px: value.max_image_dimension_px,
            max_image_total_pixels: value.max_image_total_pixels,
            max_archive_uncompressed_bytes: value.max_archive_uncompressed_bytes,
            max_archive_compression_ratio: value.max_archive_compression_ratio,
            max_pdf_file_bytes: value.max_pdf_file_bytes,
            max_pdf_pages_per_batch: value.max_pdf_pages_per_batch,
            max_pdf_object_nesting_depth: value.max_pdf_object_nesting_depth,
            max_temp_disk_bytes: value.max_temp_disk_bytes,
        }
    }
}

/// Result of a binary buffer round-trip across the FFI boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiBufferEcho {
    /// Number of transferred bytes.
    pub byte_len: u64,
    /// Deterministic FNV-1a 64-bit checksum computed in Rust.
    pub fnv1a_64: u64,
    /// Transferred payload bytes.
    pub bytes: Vec<u8>,
}

/// Job lifecycle and progress events streamed from Rust to Dart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FfiJobEvent {
    /// Job started with planned total steps.
    Started {
        /// Job identifier.
        job_id: String,
        /// Planned step count.
        total_steps: u32,
    },
    /// Incremental step progress.
    Progress {
        /// Job identifier.
        job_id: String,
        /// Completed steps.
        completed_steps: u32,
        /// Total steps.
        total_steps: u32,
        /// Redacted stage label.
        stage_label: String,
    },
    /// Job completed cleanly.
    Completed {
        /// Job identifier.
        job_id: String,
        /// Opaque local output reference.
        output_ref: String,
    },
    /// Job terminated cleanly via cooperative cancellation.
    Cancelled {
        /// Job identifier.
        job_id: String,
    },
}

/// Initializes FFI runtime hooks (required by `flutter_rust_bridge` v2).
#[flutter_rust_bridge::frb(init)]
pub fn init_app() {
    flutter_rust_bridge::setup_default_user_utils();
}

/// Returns workspace runtime topology confirming offline isolation outside `docintel-models`.
pub fn get_runtime_topology() -> Result<Vec<FfiSubsystemInfo>, String> {
    ffi_boundary("ffi", || {
        Ok(crate::runtime_topology()
            .into_iter()
            .map(|info| FfiSubsystemInfo {
                name: info.name.to_string(),
                version: info.version.to_string(),
                network_permitted: info.network_permitted,
            })
            .collect())
    })
}

/// Returns default anti-DoS `ResourceLimits` for the requested hardware tier.
pub fn get_default_resource_limits(tier: FfiDeviceTier) -> Result<FfiResourceLimits, String> {
    ffi_boundary("ffi", || Ok(ResourceLimits::for_tier(tier.into()).into()))
}

/// Validates image dimensions against the selected tier's `ResourceLimits`.
pub fn validate_image_dimensions_ffi(
    tier: FfiDeviceTier,
    width: u32,
    height: u32,
) -> Result<(), String> {
    ffi_boundary("image", || {
        ResourceLimits::for_tier(tier.into()).validate_image_dimensions(width, height)
    })
}

/// Validates a relative archive/export path against traversal and absolute-prefix attacks.
pub fn validate_relative_path_ffi(rel_path: String) -> Result<(), String> {
    ffi_boundary("types", || {
        ResourceLimits::validate_safe_relative_path(&rel_path)
    })
}

/// Computes a deterministic FNV-1a 64-bit hash and echoes the payload across the FFI boundary.
pub fn echo_zero_copy_buffer(bytes: Vec<u8>) -> Result<FfiBufferEcho, String> {
    ffi_boundary("ffi", || {
        let limits = ResourceLimits::desktop_default();
        let len_u64 = u64::try_from(bytes.len()).map_err(|_| {
            DocIntelError::limit_exceeded(
                "max_ffi_buffer_bytes",
                u64::MAX,
                limits.max_pdf_file_bytes,
            )
        })?;
        if len_u64 > limits.max_pdf_file_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_ffi_buffer_bytes",
                len_u64,
                limits.max_pdf_file_bytes,
            ));
        }

        let fnv1a_64 = fnv1a_hash(&bytes);
        Ok(FfiBufferEcho {
            byte_len: len_u64,
            fnv1a_64,
            bytes,
        })
    })
}

/// Requests cooperative cancellation for an active FFI job.
pub fn cancel_job(job_id: String) -> Result<bool, String> {
    ffi_boundary("ffi", || {
        let guard = ACTIVE_JOBS
            .lock()
            .map_err(|_| DocIntelError::EngineFailure {
                subsystem: "ffi".to_string(),
                code: "JOB_REGISTRY_POISONED".to_string(),
                detail: "active job registry lock poisoned".to_string(),
            })?;
        if let Some(token) = guard.get(&job_id) {
            token.cancel();
            Ok(true)
        } else {
            Ok(false)
        }
    })
}

/// Executes a deterministic cancellable progress stream over `StreamSink<FfiJobEvent>`.
pub fn run_cancellable_probe_stream(
    job_id: String,
    total_steps: u32,
    step_delay_ms: u32,
    sink: StreamSink<FfiJobEvent>,
) -> Result<(), String> {
    ffi_boundary("core", || {
        if job_id.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_JOB_ID",
                "job_id must not be empty",
            ));
        }
        if total_steps == 0 || total_steps > 1_000 {
            return Err(DocIntelError::limit_exceeded(
                "max_probe_steps",
                u64::from(total_steps),
                1_000,
            ));
        }
        if step_delay_ms > 200 {
            return Err(DocIntelError::limit_exceeded(
                "max_probe_step_delay_ms",
                u64::from(step_delay_ms),
                200,
            ));
        }

        let (_reg_guard, cancel_token) = JobRegistrationGuard::register(&job_id)?;
        emit_event(
            &sink,
            FfiJobEvent::Started {
                job_id: job_id.clone(),
                total_steps,
            },
        )?;

        for step in 1..=total_steps {
            if cancel_token.is_cancelled() {
                emit_event(
                    &sink,
                    FfiJobEvent::Cancelled {
                        job_id: job_id.clone(),
                    },
                )?;
                return Ok(());
            }

            if step_delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(u64::from(step_delay_ms)));
            }

            if cancel_token.is_cancelled() {
                emit_event(
                    &sink,
                    FfiJobEvent::Cancelled {
                        job_id: job_id.clone(),
                    },
                )?;
                return Ok(());
            }

            emit_event(
                &sink,
                FfiJobEvent::Progress {
                    job_id: job_id.clone(),
                    completed_steps: step,
                    total_steps,
                    stage_label: "ffi_probe".to_string(),
                },
            )?;
        }

        emit_event(
            &sink,
            FfiJobEvent::Completed {
                job_id,
                output_ref: format!("probe:{total_steps}"),
            },
        )?;
        Ok(())
    })
}

fn emit_event(sink: &StreamSink<FfiJobEvent>, event: FfiJobEvent) -> Result<(), DocIntelError> {
    sink.add(event).map_err(|_| DocIntelError::EngineFailure {
        subsystem: "ffi".to_string(),
        code: "STREAM_CLOSED".to_string(),
        detail: "Dart stream sink closed before completion".to_string(),
    })
}

fn fnv1a_hash(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = OFFSET_BASIS;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_topology_and_limits_ffi_work() {
        let topology = get_runtime_topology();
        assert!(topology.is_ok());
        if let Ok(items) = topology {
            assert_eq!(items.len(), 3);
            assert!(!items[0].network_permitted);
            assert!(!items[1].network_permitted);
            assert!(items[2].network_permitted);
        }

        let limits = get_default_resource_limits(FfiDeviceTier::LowResourceMobile);
        assert!(limits.is_ok());
        if let Ok(lim) = limits {
            assert_eq!(lim.max_image_dimension_px, 12_000);
            assert_eq!(lim.max_image_total_pixels, 50_000_000);
        }

        assert!(
            validate_image_dimensions_ffi(FfiDeviceTier::LowResourceMobile, 1920, 1080).is_ok()
        );
        assert!(
            validate_image_dimensions_ffi(FfiDeviceTier::LowResourceMobile, 12_001, 100).is_err()
        );
        assert!(validate_relative_path_ffi("pages/page_001.png".to_string()).is_ok());
        assert!(validate_relative_path_ffi("../escape.pdf".to_string()).is_err());
    }

    #[test]
    fn zero_copy_buffer_echo_preserves_bytes_and_computes_deterministic_fnv1a() {
        let empty = echo_zero_copy_buffer(Vec::new());
        assert!(empty.is_ok());
        if let Ok(res) = empty {
            assert_eq!(res.byte_len, 0);
            assert_eq!(res.fnv1a_64, 0xcbf2_9ce4_8422_2325);
            assert!(res.bytes.is_empty());
        }

        let payload = b"docintel-ffi-zero-copy".to_vec();
        let echoed = echo_zero_copy_buffer(payload.clone());
        assert!(echoed.is_ok());
        if let Ok(res) = echoed {
            assert_eq!(res.byte_len, payload.len() as u64);
            assert_eq!(res.bytes, payload);
            assert_ne!(res.fnv1a_64, 0);
        }
    }

    #[test]
    fn cancel_job_returns_false_for_unknown_job() {
        assert_eq!(cancel_job("nonexistent-job".to_string()), Ok(false));
    }
}

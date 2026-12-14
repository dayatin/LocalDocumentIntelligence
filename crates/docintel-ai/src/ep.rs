//! Hardware Execution Provider (`CoreML`, `XNNPACK`, `DirectML`, `CPU`) registration,
//! warmup latency gating, numerical parity verification, and automatic CPU fallback
//! (`REQ-AI-003`, `REQ-PERF-003`, `ADR-006`).

use std::num::NonZeroUsize;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::time::Instant;

use docintel_types::{CancelToken, DeviceTier, DocIntelError, DocIntelResult};
use ort::environment::Environment;
use ort::ep::{self, ExecutionProvider};
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use serde::{Deserialize, Serialize};

use crate::types::{
    ExecutionProviderKind, ExecutionProviderPref, HardwareProfile, OrtSessionOptions, SessionId,
    TensorDataType, TensorMap, TensorSpec, TensorValue,
};

/// Live execution-provider availability reported by the dynamically loaded ONNX Runtime binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeProviderSupport {
    /// Always expected `true` for standard CPU execution.
    pub cpu: bool,
    /// Windows DirectML compiled support in the loaded `onnxruntime` library.
    pub directml: bool,
    /// Apple CoreML compiled support in the loaded `onnxruntime` library.
    pub coreml: bool,
    /// ARM/x86 XNNPACK compiled support in the loaded `onnxruntime` library.
    pub xnnpack: bool,
}

impl RuntimeProviderSupport {
    /// Returns `true` if the loaded ONNX Runtime shared library compiled support for `kind`.
    pub const fn supports(&self, kind: ExecutionProviderKind) -> bool {
        match kind {
            ExecutionProviderKind::Cpu => self.cpu,
            ExecutionProviderKind::DirectML => self.directml,
            ExecutionProviderKind::CoreML => self.coreml,
            ExecutionProviderKind::Xnnpack => self.xnnpack,
        }
    }
}

/// Queries the dynamically loaded ONNX Runtime shared library for compiled EP availability.
pub fn probe_loaded_ort_providers() -> RuntimeProviderSupport {
    let query = |f: fn() -> ort::Result<bool>| -> bool {
        panic::catch_unwind(AssertUnwindSafe(f))
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false)
    };
    RuntimeProviderSupport {
        cpu: query(<ep::CPU as ExecutionProvider>::is_available),
        directml: query(<ep::DirectML as ExecutionProvider>::is_available),
        coreml: query(<ep::CoreML as ExecutionProvider>::is_available),
        xnnpack: query(<ep::XNNPACK as ExecutionProvider>::is_available),
    }
}

/// Reason why a hardware Execution Provider was skipped, broken, or auto-disabled in favor of CPU.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EpFallbackReason {
    /// The loaded `onnxruntime` shared library does not include this EP.
    NotAvailableInOrtBinary {
        /// Provider missing from the loaded ORT binary.
        provider: ExecutionProviderKind,
    },
    /// Host OS/hardware probe indicates this EP is unsupported on this device.
    HardwareNotSupported {
        /// Provider rejected by host hardware capability probe.
        provider: ExecutionProviderKind,
    },
    /// This EP was previously auto-disabled after a failure, parity mismatch, or slowdown.
    PreviouslyDisabled {
        /// Auto-disabled provider skipped during candidate planning.
        provider: ExecutionProviderKind,
    },
    /// EP registration or session initialization failed inside ONNX Runtime.
    RegistrationOrInitFailed {
        /// Provider that failed initialization.
        provider: ExecutionProviderKind,
        /// Non-sensitive runtime error detail.
        detail: String,
    },
    /// Accelerated EP output deviated numerically or structurally from deterministic CPU output.
    ParityMismatch {
        /// Provider whose outputs diverged from CPU reference.
        provider: ExecutionProviderKind,
        /// Observed maximum absolute difference scaled in thousandths (`1` = `0.001`).
        max_abs_diff_milli: u64,
        /// Human-readable mismatch summary.
        detail: String,
    },
    /// Warmup benchmark showed accelerated EP latency was worse than CPU beyond tolerance.
    SlowerThanCpu {
        /// Provider that failed the warmup latency gate.
        provider: ExecutionProviderKind,
        /// Median candidate EP latency in nanoseconds.
        ep_median_ns: u64,
        /// Median deterministic CPU latency in nanoseconds.
        cpu_median_ns: u64,
    },
}

/// Per-provider attempt/skip audit entry emitted during session EP routing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpAttemptRecord {
    /// Candidate execution provider evaluated.
    pub provider: ExecutionProviderKind,
    /// `true` when this provider ultimately backed the active session.
    pub selected: bool,
    /// Reason when skipped or fallen back (`None` if cleanly selected).
    pub reason: Option<EpFallbackReason>,
}

/// Warmup parity and latency benchmark specification executed when loading an accelerated EP.
#[derive(Debug, Clone)]
pub struct EpWarmupSpec {
    /// Deterministic sample input tensors used for warmup parity & speed comparison against CPU.
    pub reference_inputs: TensorMap,
    /// Untimed warmup passes per EP (`default 1`).
    pub warmup_runs: usize,
    /// Timed inference passes per EP whose median latency is compared (`default 3`).
    pub bench_runs: usize,
    /// Maximum allowed element-wise float32 absolute error vs CPU (`default 1e-3`).
    pub max_abs_diff_f32: f32,
    /// Maximum allowed slowdown multiplier vs CPU before auto-disabling (`default 1.05`).
    pub max_slowdown_ratio: f32,
}

impl EpWarmupSpec {
    /// Builds a validated default warmup parity & latency spec from representative model inputs.
    pub fn with_inputs(reference_inputs: TensorMap) -> DocIntelResult<Self> {
        if reference_inputs.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_WARMUP_INPUTS",
                "warmup parity verification requires at least one reference tensor",
            ));
        }
        Ok(Self {
            reference_inputs,
            warmup_runs: 1,
            bench_runs: 3,
            max_abs_diff_f32: 1e-3,
            max_slowdown_ratio: 1.05,
        })
    }

    pub(crate) fn validate(&self) -> DocIntelResult<()> {
        if self.reference_inputs.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_WARMUP_INPUTS",
                "warmup parity verification requires at least one reference tensor",
            ));
        }
        if self.bench_runs == 0 {
            return Err(DocIntelError::invalid_input(
                "INVALID_BENCH_RUNS",
                "warmup bench_runs must be >= 1",
            ));
        }
        if !self.max_abs_diff_f32.is_finite() || self.max_abs_diff_f32 < 0.0 {
            return Err(DocIntelError::invalid_input(
                "INVALID_PARITY_TOLERANCE",
                "max_abs_diff_f32 must be finite and >= 0",
            ));
        }
        if !self.max_slowdown_ratio.is_finite() || self.max_slowdown_ratio <= 0.0 {
            return Err(DocIntelError::invalid_input(
                "INVALID_SLOWDOWN_RATIO",
                "max_slowdown_ratio must be finite and > 0",
            ));
        }
        Ok(())
    }
}

/// Parity and latency comparison summary between a candidate EP and deterministic CPU execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpParityReport {
    /// Candidate execution provider evaluated against CPU.
    pub candidate_provider: ExecutionProviderKind,
    /// Reference provider (`ExecutionProviderKind::Cpu`).
    pub reference_provider: ExecutionProviderKind,
    /// `true` when outputs matched CPU within tolerance (`Float32` max_abs_diff & exact integer/shape parity).
    pub parity_passed: bool,
    /// Observed maximum absolute deviation across float outputs (`0.0` for exact match).
    pub max_abs_diff: f32,
    /// Observed maximum relative deviation across float outputs (`0.0` for exact match).
    pub max_rel_diff: f32,
    /// Candidate EP median execution time in nanoseconds.
    pub candidate_median_ns: u64,
    /// Reference CPU median execution time in nanoseconds.
    pub cpu_median_ns: u64,
    /// Candidate EP median execution time in microseconds.
    pub candidate_median_us: u64,
    /// Reference CPU median execution time in microseconds.
    pub cpu_median_us: u64,
    /// Speedup ratio (`cpu_median_ns / candidate_median_ns`, or `1.0` when sub-microsecond).
    pub speedup_vs_cpu: f32,
    /// `true` when candidate EP met the latency threshold against CPU.
    pub faster_than_cpu_gate_passed: bool,
    /// Output tensor names that violated parity or shape equality.
    pub mismatched_outputs: Vec<String>,
}

/// Full outcome returned by `OrtRuntime::load_session_with_ep_outcome`.
#[derive(Debug, Clone, PartialEq)]
pub struct EpLoadOutcome {
    /// Assigned loaded session handle.
    pub session_id: SessionId,
    /// Concrete execution provider backing the session.
    pub active_provider: ExecutionProviderKind,
    /// `true` when an accelerated EP was requested (explicitly or via `Auto`) and runtime fell back to CPU.
    pub fell_back_to_cpu: bool,
    /// Attempt/skip audit trail across candidate EPs.
    pub attempts: Vec<EpAttemptRecord>,
    /// Optional parity and warmup latency report when an accelerated EP was verified against CPU.
    pub parity_report: Option<EpParityReport>,
}

/// Ordered candidate EP plan produced by [`plan_ep_candidates`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpCandidatePlan {
    /// Execution providers to attempt in priority order (`Cpu` included when auto-fallback enabled).
    pub candidates: Vec<ExecutionProviderKind>,
    /// Pre-flight skip audit records (missing in ORT binary, unsupported hardware, or auto-disabled).
    pub preflight_skips: Vec<EpAttemptRecord>,
    /// `true` if a non-CPU accelerated EP was requested or eligible.
    pub accelerator_desired: bool,
}

/// Computes an ordered candidate EP attempt plan from user preference, OS hardware profile,
/// compiled ORT binary support, and the runtime's auto-disabled EP set.
pub fn plan_ep_candidates(
    pref: ExecutionProviderPref,
    profile: &HardwareProfile,
    ort_support: RuntimeProviderSupport,
    disabled_providers: &[ExecutionProviderKind],
    allow_cpu_fallback: bool,
) -> EpCandidatePlan {
    let desired: Vec<ExecutionProviderKind> = match pref {
        ExecutionProviderPref::CpuOnly => Vec::new(),
        ExecutionProviderPref::DirectML => vec![ExecutionProviderKind::DirectML],
        ExecutionProviderPref::CoreML => vec![ExecutionProviderKind::CoreML],
        ExecutionProviderPref::Xnnpack => vec![ExecutionProviderKind::Xnnpack],
        ExecutionProviderPref::Auto => profile
            .available_providers
            .iter()
            .copied()
            .filter(|ep| *ep != ExecutionProviderKind::Cpu)
            .collect(),
    };

    let mut candidates = Vec::new();
    let mut preflight_skips = Vec::new();

    for ep in &desired {
        if disabled_providers.contains(ep) {
            preflight_skips.push(EpAttemptRecord {
                provider: *ep,
                selected: false,
                reason: Some(EpFallbackReason::PreviouslyDisabled { provider: *ep }),
            });
            continue;
        }
        if !hardware_supports_ep(profile, *ep) {
            preflight_skips.push(EpAttemptRecord {
                provider: *ep,
                selected: false,
                reason: Some(EpFallbackReason::HardwareNotSupported { provider: *ep }),
            });
            continue;
        }
        if !ort_support.supports(*ep) {
            preflight_skips.push(EpAttemptRecord {
                provider: *ep,
                selected: false,
                reason: Some(EpFallbackReason::NotAvailableInOrtBinary { provider: *ep }),
            });
            continue;
        }
        if !candidates.contains(ep) {
            candidates.push(*ep);
        }
    }

    if pref == ExecutionProviderPref::CpuOnly || allow_cpu_fallback {
        candidates.push(ExecutionProviderKind::Cpu);
    }

    EpCandidatePlan {
        candidates,
        preflight_skips,
        accelerator_desired: !desired.is_empty(),
    }
}

pub(crate) const fn hardware_supports_ep(
    profile: &HardwareProfile,
    ep: ExecutionProviderKind,
) -> bool {
    match ep {
        ExecutionProviderKind::Cpu => true,
        ExecutionProviderKind::DirectML => {
            cfg!(target_os = "windows") && profile.accelerators.directml_supported
        }
        ExecutionProviderKind::CoreML => {
            cfg!(any(target_os = "macos", target_os = "ios"))
                && profile.accelerators.coreml_supported
        }
        ExecutionProviderKind::Xnnpack => {
            profile.accelerators.xnnpack_supported || profile.cpu.has_fast_simd
        }
    }
}

/// Builds and commits an ONNX Runtime [`Session`] strictly bound to a single requested
/// [`ExecutionProviderKind`] (`error_on_failure` enforced for non-CPU EPs so broken EPs never
/// fall back silently without being detected).
pub(crate) fn commit_session_for_ep(
    env: &Environment,
    model_path: &Path,
    provider: ExecutionProviderKind,
    profile: &HardwareProfile,
    intra_threads: usize,
    options: &OrtSessionOptions,
) -> DocIntelResult<Session> {
    commit_session_internal(
        env,
        model_path,
        provider,
        profile,
        intra_threads,
        options,
        None,
    )
}

/// Runs ONNX Runtime's `GraphOptimizationLevel::Level3` graph optimizer cleanly over
/// `input_model_path`, serializes the fused/folded model to `optimized_model_path`, and returns
/// before/after node-count and byte-size savings (`REQ-PERF-003`).
pub(crate) fn optimize_onnx_graph_with_ort(
    env: &Environment,
    input_model_path: &Path,
    optimized_model_path: &Path,
    profile: &HardwareProfile,
    options: &OrtSessionOptions,
) -> DocIntelResult<crate::pruning::OrtOptimizedGraphReport> {
    let max_bytes = options.max_model_bytes.max(1);
    let input_summary = crate::pruning::inspect_onnx_file(input_model_path, max_bytes)?;

    if let Some(parent) = optimized_model_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            ai_err(
                "ORT_OPT_MKDIR",
                format!("cannot create {}: {e}", parent.display()),
            )
        })?;
    }

    let mut opt_options = *options;
    opt_options.enable_graph_optimizations = true;
    let intra_threads = if opt_options.intra_threads == 0 {
        profile.device_tier.max_page_workers(profile.logical_cores) as usize
    } else {
        opt_options.intra_threads
    };

    let _session = commit_session_internal(
        env,
        input_model_path,
        ExecutionProviderKind::Cpu,
        profile,
        intra_threads,
        &opt_options,
        Some(optimized_model_path),
    )?;

    let optimized_summary = crate::pruning::inspect_onnx_file(optimized_model_path, max_bytes)?;
    let input_bytes = input_summary.file_bytes;
    let optimized_bytes = optimized_summary.file_bytes;
    let bytes_saved = input_bytes.saturating_sub(optimized_bytes);
    let size_reduction_pct = if input_bytes == 0 {
        0.0
    } else {
        ((input_bytes as f64 - optimized_bytes as f64) / input_bytes as f64 * 100.0) as f32
    };
    let baseline_nodes = input_summary.node_count;
    let optimized_nodes = optimized_summary.node_count;
    let nodes_eliminated = baseline_nodes.saturating_sub(optimized_nodes);

    Ok(crate::pruning::OrtOptimizedGraphReport {
        input_bytes,
        optimized_bytes,
        bytes_saved,
        size_reduction_pct,
        baseline_nodes,
        optimized_nodes,
        nodes_eliminated,
        input_summary,
        optimized_summary,
    })
}

fn commit_session_internal(
    env: &Environment,
    model_path: &Path,
    provider: ExecutionProviderKind,
    profile: &HardwareProfile,
    intra_threads: usize,
    options: &OrtSessionOptions,
    optimized_model_output_path: Option<&Path>,
) -> DocIntelResult<Session> {
    let model_path = model_path.to_path_buf();
    let optimized_output = optimized_model_output_path.map(Path::to_path_buf);
    let opt_level = if options.enable_graph_optimizations {
        GraphOptimizationLevel::Level3
    } else {
        GraphOptimizationLevel::Disable
    };
    let clamped_threads = intra_threads.max(1);
    let device_tier = profile.device_tier;
    let has_npu = profile.accelerators.npu_detected;
    let inter_threads = options.inter_threads.max(1);
    let enable_mem_pattern =
        options.enable_memory_pattern && provider != ExecutionProviderKind::DirectML;
    let enable_prepacking = options.enable_prepacking;
    let spin_enabled = match options.intra_op_spinning {
        Some(explicit) => explicit && provider != ExecutionProviderKind::Xnnpack,
        None => {
            provider != ExecutionProviderKind::Xnnpack
                && device_tier != DeviceTier::LowResourceMobile
        }
    };

    panic::catch_unwind(AssertUnwindSafe(|| -> DocIntelResult<Session> {
        let mut builder = Session::builder(env)
            .map_err(|e| ai_err("ORT_SESSION_BUILDER", e.to_string()))?
            .with_optimization_level(opt_level)
            .map_err(|e| ai_err("ORT_OPT_LEVEL", e.to_string()))?
            .with_parallel_execution(false)
            .map_err(|e| ai_err("ORT_PARALLEL_EXEC", e.to_string()))?
            .with_memory_pattern(enable_mem_pattern)
            .map_err(|e| ai_err("ORT_MEM_PATTERN", e.to_string()))?
            .with_prepacking(enable_prepacking)
            .map_err(|e| ai_err("ORT_PREPACKING", e.to_string()))?
            .with_inter_threads(inter_threads)
            .map_err(|e| ai_err("ORT_INTER_THREADS", e.to_string()))?;

        if let Some(opt_path) = &optimized_output {
            builder = builder
                .with_optimized_model_path(opt_path)
                .map_err(|e| ai_err("ORT_OPT_MODEL_PATH", e.to_string()))?;
        }

        let dispatch = match provider {
            ExecutionProviderKind::Cpu => {
                builder = builder
                    .with_intra_op_spinning(spin_enabled)
                    .map_err(|e| ai_err("ORT_INTRA_SPIN", e.to_string()))?
                    .with_intra_threads(clamped_threads)
                    .map_err(|e| ai_err("ORT_INTRA_THREADS", e.to_string()))?;
                ep::CPU::default()
                    .with_arena_allocator(enable_mem_pattern)
                    .build()
            }
            ExecutionProviderKind::DirectML => {
                builder = builder
                    .with_intra_threads(clamped_threads)
                    .map_err(|e| ai_err("ORT_INTRA_THREADS", e.to_string()))?;
                let dml_pref = match device_tier {
                    DeviceTier::LowResourceMobile => {
                        ep::directml::PerformancePreference::MinimumPower
                    }
                    DeviceTier::StandardMobileOrLaptop => {
                        ep::directml::PerformancePreference::Default
                    }
                    DeviceTier::HighSpecDesktop => {
                        ep::directml::PerformancePreference::HighPerformance
                    }
                };
                let dml_filter = if has_npu && device_tier != DeviceTier::HighSpecDesktop {
                    ep::directml::DeviceFilter::Any
                } else {
                    ep::directml::DeviceFilter::Gpu
                };
                ep::DirectML::default()
                    .with_performance_preference(dml_pref)
                    .with_device_filter(dml_filter)
                    .build()
                    .error_on_failure()
            }
            ExecutionProviderKind::CoreML => {
                builder = builder
                    .with_intra_threads(clamped_threads)
                    .map_err(|e| ai_err("ORT_INTRA_THREADS", e.to_string()))?;
                let units = if has_npu {
                    ep::coreml::ComputeUnits::CPUAndNeuralEngine
                } else {
                    ep::coreml::ComputeUnits::All
                };
                let strategy = match device_tier {
                    DeviceTier::HighSpecDesktop => {
                        ep::coreml::SpecializationStrategy::FastPrediction
                    }
                    _ => ep::coreml::SpecializationStrategy::Default,
                };
                ep::CoreML::default()
                    .with_compute_units(units)
                    .with_specialization_strategy(strategy)
                    .build()
                    .error_on_failure()
            }
            ExecutionProviderKind::Xnnpack => {
                // Per `ort::ep::XNNPACK` docs: disable ORT CPU spinning and pin ORT intra pool to 1
                // so XNNPACK's own threadpool avoids CPU thread contention.
                builder = builder
                    .with_intra_op_spinning(false)
                    .map_err(|e| ai_err("ORT_INTRA_SPIN", e.to_string()))?
                    .with_intra_threads(1)
                    .map_err(|e| ai_err("ORT_INTRA_THREADS", e.to_string()))?;
                let xnn_threads = NonZeroUsize::new(clamped_threads).unwrap_or(NonZeroUsize::MIN);
                ep::XNNPACK::default()
                    .with_intra_op_num_threads(xnn_threads)
                    .build()
                    .error_on_failure()
            }
        };

        builder = builder
            .with_execution_providers([dispatch])
            .map_err(|e| ai_err("ORT_EP_BIND", e.to_string()))?;

        builder
            .commit_from_file(&model_path)
            .map_err(|e| ai_err("ORT_LOAD_MODEL", e.to_string()))
    }))
    .map_err(|_| {
        ai_err(
            "ORT_LOAD_PANIC",
            "ONNX Runtime panicked while loading model",
        )
    })?
}

/// Evaluates numerical parity and warmup latency gate between candidate EP outputs/timings
/// and reference CPU outputs/timings (`REQ-AI-003`, `REQ-PERF-003`).
pub fn evaluate_parity_and_speed_gate(
    candidate_provider: ExecutionProviderKind,
    candidate_outputs: &TensorMap,
    cpu_outputs: &TensorMap,
    candidate_median_ns: u64,
    cpu_median_ns: u64,
    max_abs_diff_tol: f32,
    max_slowdown_ratio: f32,
) -> DocIntelResult<EpParityReport> {
    if !max_abs_diff_tol.is_finite() || max_abs_diff_tol < 0.0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_PARITY_TOLERANCE",
            "max_abs_diff_tol must be finite and >= 0",
        ));
    }
    if !max_slowdown_ratio.is_finite() || max_slowdown_ratio <= 0.0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_SLOWDOWN_RATIO",
            "max_slowdown_ratio must be finite and > 0",
        ));
    }

    let (parity_passed, max_abs_diff, max_rel_diff, mismatched_outputs) =
        compare_tensor_maps(candidate_outputs, cpu_outputs, max_abs_diff_tol)?;

    let (speedup_vs_cpu, faster_than_cpu_gate_passed) = if candidate_provider
        == ExecutionProviderKind::Cpu
        || (candidate_median_ns == 0 && cpu_median_ns == 0)
    {
        (1.0, true)
    } else {
        let cpu_f = (cpu_median_ns.max(1)) as f64;
        let ep_f = (candidate_median_ns.max(1)) as f64;
        let speedup = (cpu_f / ep_f) as f32;
        let gate = ep_f <= cpu_f * f64::from(max_slowdown_ratio);
        (speedup, gate)
    };

    Ok(EpParityReport {
        candidate_provider,
        reference_provider: ExecutionProviderKind::Cpu,
        parity_passed,
        max_abs_diff,
        max_rel_diff,
        candidate_median_ns,
        cpu_median_ns,
        candidate_median_us: candidate_median_ns / 1_000,
        cpu_median_us: cpu_median_ns / 1_000,
        speedup_vs_cpu,
        faster_than_cpu_gate_passed,
        mismatched_outputs,
    })
}

/// Compares two [`TensorMap`] outputs across names, shapes, dtypes, NaN/Inf absence, and element deltas.
pub fn compare_tensor_maps(
    candidate: &TensorMap,
    reference: &TensorMap,
    max_abs_diff_tol: f32,
) -> DocIntelResult<(bool, f32, f32, Vec<String>)> {
    if candidate.is_empty() || reference.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_PARITY_OUTPUTS",
            "parity check requires non-empty candidate and reference outputs",
        ));
    }

    let mut max_abs_diff: f32 = 0.0;
    let mut max_rel_diff: f32 = 0.0;
    let mut mismatched = Vec::new();

    for (name, ref_val) in reference {
        let Some(cand_val) = candidate.get(name) else {
            mismatched.push(name.clone());
            continue;
        };
        if cand_val.shape() != ref_val.shape() {
            mismatched.push(name.clone());
            continue;
        }
        match (cand_val, ref_val) {
            (TensorValue::Float32(c), TensorValue::Float32(r)) => {
                let mut tensor_ok = true;
                for (&cv, &rv) in c.iter().zip(r.iter()) {
                    if !cv.is_finite() || !rv.is_finite() {
                        tensor_ok = false;
                        max_abs_diff = f32::INFINITY;
                        max_rel_diff = f32::INFINITY;
                        break;
                    }
                    let abs_d = (cv - rv).abs();
                    let rel_d = abs_d / rv.abs().max(1e-6);
                    max_abs_diff = max_abs_diff.max(abs_d);
                    max_rel_diff = max_rel_diff.max(rel_d);
                    if abs_d > max_abs_diff_tol {
                        tensor_ok = false;
                    }
                }
                if !tensor_ok {
                    mismatched.push(name.clone());
                }
            }
            (TensorValue::Int64(c), TensorValue::Int64(r)) => {
                if c != r {
                    mismatched.push(name.clone());
                }
            }
            (TensorValue::Uint8(c), TensorValue::Uint8(r)) => {
                if c != r {
                    mismatched.push(name.clone());
                }
            }
            _ => {
                mismatched.push(name.clone());
            }
        }
    }

    for extra in candidate.keys() {
        if !reference.contains_key(extra) && !mismatched.contains(extra) {
            mismatched.push(extra.clone());
        }
    }

    let parity_passed = mismatched.is_empty();
    Ok((parity_passed, max_abs_diff, max_rel_diff, mismatched))
}

/// Benchmarks an initialized ONNX `Session` cleanly across warmup + timed runs and returns the
/// final output [`TensorMap`] alongside the median latency in nanoseconds.
pub(crate) fn benchmark_session_median_ns(
    session: &mut Session,
    input_specs: &[TensorSpec],
    output_specs: &[TensorSpec],
    inputs: &TensorMap,
    warmup_runs: usize,
    bench_runs: usize,
    cancel: &CancelToken,
) -> DocIntelResult<(TensorMap, u64)> {
    validate_inputs_against_specs(inputs, input_specs)?;

    for _ in 0..warmup_runs {
        cancel.check("ep_warmup_pass")?;
        let _ = run_session_once(session, output_specs, inputs)?;
    }

    let mut samples_ns = Vec::with_capacity(bench_runs);
    let mut last_outputs: Option<TensorMap> = None;

    for _ in 0..bench_runs {
        cancel.check("ep_bench_pass")?;
        let start = Instant::now();
        let out = run_session_once(session, output_specs, inputs)?;
        let elapsed_ns = start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
        samples_ns.push(elapsed_ns);
        last_outputs = Some(out);
    }

    samples_ns.sort_unstable();
    let median_ns = samples_ns[samples_ns.len() / 2];
    let outputs = last_outputs.ok_or_else(|| {
        DocIntelError::invalid_input("INVALID_BENCH_RUNS", "bench_runs produced no output")
    })?;
    Ok((outputs, median_ns))
}

pub(crate) fn validate_inputs_against_specs(
    inputs: &TensorMap,
    input_specs: &[TensorSpec],
) -> DocIntelResult<()> {
    if inputs.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_TENSOR_INPUTS",
            "at least one named input tensor is required",
        ));
    }
    for name in inputs.keys() {
        if !input_specs.iter().any(|s| s.name == *name) {
            return Err(DocIntelError::invalid_input(
                "UNKNOWN_INPUT_TENSOR",
                format!("model does not declare input tensor '{name}'"),
            ));
        }
    }
    Ok(())
}

pub(crate) fn run_session_once(
    session: &mut Session,
    output_specs: &[TensorSpec],
    inputs: &TensorMap,
) -> DocIntelResult<TensorMap> {
    let ort_inputs = build_ort_inputs(inputs)?;
    panic::catch_unwind(AssertUnwindSafe(|| -> DocIntelResult<TensorMap> {
        let outputs = session
            .run(ort_inputs)
            .map_err(|e| ai_err("ORT_RUN_FAILED", e.to_string()))?;

        let mut result = TensorMap::new();
        for spec in output_specs {
            let dyn_val = &outputs[spec.name.as_str()];
            let extracted = extract_tensor_value(dyn_val, spec.element_type)?;
            result.insert(spec.name.clone(), extracted);
        }
        Ok(result)
    }))
    .map_err(|_| ai_err("ORT_RUN_PANIC", "ONNX Runtime panicked during inference"))?
}

fn build_ort_inputs(
    inputs: &TensorMap,
) -> DocIntelResult<Vec<(String, ort::session::SessionInputValue<'_>)>> {
    use ort::value::TensorRef;
    let mut pairs = Vec::with_capacity(inputs.len());
    for (name, val) in inputs {
        let sess_val = match val {
            TensorValue::Float32(arr) => TensorRef::from_array_view(arr.view())
                .map_err(|e| ai_err("ORT_TENSOR_VIEW", e.to_string()))?
                .into_dyn()
                .into(),
            TensorValue::Int64(arr) => TensorRef::from_array_view(arr.view())
                .map_err(|e| ai_err("ORT_TENSOR_VIEW", e.to_string()))?
                .into_dyn()
                .into(),
            TensorValue::Uint8(arr) => TensorRef::from_array_view(arr.view())
                .map_err(|e| ai_err("ORT_TENSOR_VIEW", e.to_string()))?
                .into_dyn()
                .into(),
        };
        pairs.push((name.clone(), sess_val));
    }
    Ok(pairs)
}

fn extract_tensor_value(
    dyn_val: &ort::value::DynValue,
    hint: Option<TensorDataType>,
) -> DocIntelResult<TensorValue> {
    use ort::value::{TensorElementType, ValueType};

    let inferred = match dyn_val.dtype() {
        ValueType::Tensor { ty, .. } => match *ty {
            TensorElementType::Float32 => Some(TensorDataType::Float32),
            TensorElementType::Int64 => Some(TensorDataType::Int64),
            TensorElementType::Uint8 => Some(TensorDataType::Uint8),
            _ => None,
        },
        _ => hint,
    };

    match inferred {
        Some(TensorDataType::Float32) | None => {
            let view = dyn_val
                .try_extract_array::<f32>()
                .map_err(|e| ai_err("ORT_EXTRACT_F32", e.to_string()))?;
            Ok(TensorValue::Float32(view.to_owned()))
        }
        Some(TensorDataType::Int64) => {
            let view = dyn_val
                .try_extract_array::<i64>()
                .map_err(|e| ai_err("ORT_EXTRACT_I64", e.to_string()))?;
            Ok(TensorValue::Int64(view.to_owned()))
        }
        Some(TensorDataType::Uint8) => {
            let view = dyn_val
                .try_extract_array::<u8>()
                .map_err(|e| ai_err("ORT_EXTRACT_U8", e.to_string()))?;
            Ok(TensorValue::Uint8(view.to_owned()))
        }
    }
}

fn ai_err(code: &str, detail: impl Into<String>) -> DocIntelError {
    DocIntelError::EngineFailure {
        subsystem: "ai".to_string(),
        code: code.to_string(),
        detail: detail.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{AcceleratorCapabilities, CpuCapabilities, MemoryCapabilities};
    use crate::types::ModelTierPref;

    fn sample_profile(
        os: &str,
        directml: bool,
        coreml: bool,
        xnnpack: bool,
        available: Vec<ExecutionProviderKind>,
    ) -> HardwareProfile {
        HardwareProfile {
            device_tier: DeviceTier::HighSpecDesktop,
            logical_cores: 8,
            available_providers: available,
            cpu: CpuCapabilities {
                arch: "x86_64".to_string(),
                os: os.to_string(),
                logical_cores: 8,
                physical_cores_est: 4,
                simd_features: vec!["avx2".to_string()],
                has_fast_simd: true,
            },
            memory: MemoryCapabilities {
                total_ram_mb: 16_384,
                available_ram_mb: 8_192,
                memory_load_pct: 50,
                os_probe_verified: true,
            },
            accelerators: AcceleratorCapabilities {
                directml_supported: directml,
                coreml_supported: coreml,
                xnnpack_supported: xnnpack,
                npu_detected: coreml,
                adapter_labels: Vec::new(),
            },
            recommended_model_tier: ModelTierPref::Accurate,
            recommended_workers: 4,
            peak_rss_budget_mb: 3072,
            tile_cache_budget_mb: 512,
            classification_reason: "test profile".to_string(),
        }
    }

    #[test]
    fn ep_candidate_planner_filters_missing_disabled_and_falls_back_to_cpu() {
        let profile = sample_profile(
            "windows",
            true,
            false,
            true,
            vec![
                ExecutionProviderKind::DirectML,
                ExecutionProviderKind::Xnnpack,
                ExecutionProviderKind::Cpu,
            ],
        );
        let ort_support = RuntimeProviderSupport {
            cpu: true,
            directml: false,
            coreml: false,
            xnnpack: true,
        };

        // DirectML absent from ORT binary, XNNPACK disabled => lands cleanly on CPU.
        let plan = plan_ep_candidates(
            ExecutionProviderPref::Auto,
            &profile,
            ort_support,
            &[ExecutionProviderKind::Xnnpack],
            true,
        );
        assert_eq!(plan.candidates, vec![ExecutionProviderKind::Cpu]);
        assert!(plan.accelerator_desired);
        assert_eq!(plan.preflight_skips.len(), 2);

        // With XNNPACK enabled and present in ORT binary, XNNPACK precedes CPU.
        let plan_with_xnn = plan_ep_candidates(
            ExecutionProviderPref::Auto,
            &profile,
            ort_support,
            &[],
            true,
        );
        assert!(plan_with_xnn
            .candidates
            .ends_with(&[ExecutionProviderKind::Cpu]));
        assert_eq!(plan_with_xnn.candidates[0], ExecutionProviderKind::Xnnpack);
    }

    #[test]
    fn parity_and_speed_gate_detects_numerical_drift_and_slower_ep() -> DocIntelResult<()> {
        let mut cpu_out = TensorMap::new();
        cpu_out.insert(
            "Y".to_string(),
            TensorValue::from_f32(&[1, 2], vec![8.5, -2.25])?,
        );

        let mut ok_ep_out = TensorMap::new();
        ok_ep_out.insert(
            "Y".to_string(),
            TensorValue::from_f32(&[1, 2], vec![8.5002, -2.2501])?,
        );

        let pass = evaluate_parity_and_speed_gate(
            ExecutionProviderKind::Xnnpack,
            &ok_ep_out,
            &cpu_out,
            400_000,
            900_000,
            1e-3,
            1.05,
        )?;
        assert!(pass.parity_passed);
        assert!(pass.faster_than_cpu_gate_passed);
        assert!(pass.speedup_vs_cpu > 2.0);

        // Slower EP triggers latency gate failure.
        let slow = evaluate_parity_and_speed_gate(
            ExecutionProviderKind::DirectML,
            &ok_ep_out,
            &cpu_out,
            1_500_000,
            900_000,
            1e-3,
            1.05,
        )?;
        assert!(slow.parity_passed);
        assert!(!slow.faster_than_cpu_gate_passed);

        // Numerical drift beyond tolerance fails parity gate.
        let mut drifted = TensorMap::new();
        drifted.insert(
            "Y".to_string(),
            TensorValue::from_f32(&[1, 2], vec![8.75, -2.25])?,
        );
        let mismatch = evaluate_parity_and_speed_gate(
            ExecutionProviderKind::CoreML,
            &drifted,
            &cpu_out,
            300_000,
            900_000,
            1e-3,
            1.05,
        )?;
        assert!(!mismatch.parity_passed);
        assert_eq!(mismatch.mismatched_outputs, vec!["Y".to_string()]);

        // NaN, Int64/Uint8 mismatch, and shape difference are flagged cleanly.
        let mut nan_out = TensorMap::new();
        nan_out.insert(
            "Y".to_string(),
            TensorValue::from_f32(&[1, 2], vec![f32::NAN, -2.25])?,
        );
        let (nan_ok, _, _, nan_bad) = compare_tensor_maps(&nan_out, &cpu_out, 1e-3)?;
        assert!(!nan_ok);
        assert_eq!(nan_bad, vec!["Y".to_string()]);

        let mut int_ref = TensorMap::new();
        int_ref.insert("ids".to_string(), TensorValue::from_i64(&[2], vec![42, 7])?);
        int_ref.insert("mask".to_string(), TensorValue::from_u8(&[2], vec![1, 0])?);

        let mut int_bad = TensorMap::new();
        int_bad.insert("ids".to_string(), TensorValue::from_i64(&[2], vec![42, 8])?);
        int_bad.insert("mask".to_string(), TensorValue::from_u8(&[2], vec![1, 0])?);
        let (int_ok, _, _, int_diff) = compare_tensor_maps(&int_bad, &int_ref, 1e-3)?;
        assert!(!int_ok);
        assert_eq!(int_diff, vec!["ids".to_string()]);

        Ok(())
    }
}

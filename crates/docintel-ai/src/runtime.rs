//! Dynamic-loaded ONNX Runtime (`ort`) wrapper implementing [`InferenceRuntime`] (`REQ-AI-001`, `ADR-006`).
//!
//! Enforces zero-network dynamic library discovery, telemetry opt-out (`with_telemetry(false)`),
//! `catch_unwind` FFI guards, pre-flight `.onnx` file caps, and deterministic CPU fallback.

use std::collections::HashMap;
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use docintel_types::{CancelToken, DeviceTier, DocIntelError, DocIntelResult};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::{Outlet, TensorElementType, ValueType};
use serde::{Deserialize, Serialize};

use crate::ep::{
    benchmark_session_median_ns, commit_session_for_ep, evaluate_parity_and_speed_gate,
    hardware_supports_ep, plan_ep_candidates, probe_loaded_ort_providers, run_session_once,
    validate_inputs_against_specs, EpAttemptRecord, EpFallbackReason, EpLoadOutcome,
    EpParityReport, EpWarmupSpec, RuntimeProviderSupport,
};
use crate::model_selector::{
    default_max_loaded_sessions, estimate_onnx_runtime_ram_mb, recommend_model_tier,
    select_adaptive_model_candidate, AdaptiveModelPolicy, AdaptiveSelectionDecision,
    ModelFootprintSpec,
};
use crate::types::{
    ExecutionProviderKind, ExecutionProviderPref, HardwareProfile, ModelTierPref,
    OrtSessionOptions, SessionDescriptor, SessionId, TensorDataType, TensorMap, TensorSpec,
    TensorValue, VerifiedModelRef,
};

static ORT_ENV_SINGLETON: OnceLock<Environment> = OnceLock::new();
static ORT_INIT_MUTEX: Mutex<()> = Mutex::new(());

/// Trait contract for local neural model inference (`docs/architecture/0.2.3`).
pub trait InferenceRuntime: Send + Sync {
    /// Returns the runtime's hardware tier and available execution providers.
    fn hardware_profile(&self) -> HardwareProfile;

    /// Validates and loads a local ONNX model into an isolated inference session.
    fn load_session(
        &self,
        model: &VerifiedModelRef,
        ep_pref: ExecutionProviderPref,
    ) -> DocIntelResult<SessionId>;

    /// Executes synchronous inference on a loaded session with cooperative cancellation checks.
    fn run(
        &self,
        session: SessionId,
        inputs: TensorMap,
        cancel: &CancelToken,
    ) -> DocIntelResult<TensorMap>;

    /// Returns tensor metadata descriptors (`inputs`, `outputs`, active EP) for a loaded session.
    fn describe_session(&self, session: SessionId) -> DocIntelResult<SessionDescriptor>;

    /// Unloads a loaded session and releases its native ONNX Runtime memory.
    fn unload_session(&self, session: SessionId) -> DocIntelResult<()>;

    /// Optional pool warmup hint allowing runtimes that support session replication to
    /// prepare `desired_replicas` concurrent session handles (`8.1.1`).
    fn prewarm_session_replicas(
        &self,
        _session: SessionId,
        _desired_replicas: usize,
        _cancel: &CancelToken,
    ) -> DocIntelResult<usize> {
        Ok(1)
    }
}

/// Per-session pool telemetry reporting active replicas, concurrency high-water mark,
/// and reuse hits (`8.1.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrtSessionPoolStats {
    /// Logical session handle inside [`OrtRuntime`].
    pub session_id: SessionId,
    /// Logical model identifier.
    pub model_id: String,
    /// Active execution provider serving this pool.
    pub active_provider: ExecutionProviderKind,
    /// Total compiled ORT `Session` replicas currently instantiated in this pool.
    pub active_replicas: usize,
    /// Configured upper bound on replicas for this pool.
    pub max_replicas: usize,
    /// Replicas currently checked out by worker threads.
    pub in_flight: usize,
    /// High-water mark of simultaneous in-flight inference calls observed on this pool.
    pub peak_concurrent_in_flight: usize,
    /// Checkouts served immediately from an idle pooled replica without creating a new session.
    pub pool_hits: u64,
    /// Total ONNX `Session` replicas constructed for this pool (including the initial session).
    pub replicas_created: u64,
    /// Estimated total resident RAM (`MiB`) across all active replicas in this pool.
    pub estimated_total_rss_mb: u32,
}

struct SessionPoolState {
    idle: Vec<Session>,
    total_created: usize,
    in_flight: usize,
    peak_concurrent_in_flight: usize,
    pool_hits: u64,
    replicas_created: u64,
}

struct ActiveSessionPool {
    model_id: String,
    model_path: PathBuf,
    active_provider: ExecutionProviderKind,
    input_specs: Vec<TensorSpec>,
    output_specs: Vec<TensorSpec>,
    estimated_per_replica_rss_mb: u32,
    max_replicas: usize,
    rss_budget_mb: u32,
    intra_threads: usize,
    profile: HardwareProfile,
    session_options: OrtSessionOptions,
    runtime_rss_total_mb: Arc<AtomicU32>,
    state: Mutex<SessionPoolState>,
    cv: Condvar,
}

struct PooledSessionLease<'a> {
    pool: &'a ActiveSessionPool,
    session: Option<Session>,
}

impl Drop for PooledSessionLease<'_> {
    fn drop(&mut self) {
        let returned = self.session.take();
        if let Ok(mut st) = self.pool.state.lock() {
            if let Some(s) = returned {
                st.idle.push(s);
            }
            st.in_flight = st.in_flight.saturating_sub(1);
            self.pool.cv.notify_one();
        }
    }
}

struct ReplicaSlotReservation<'a> {
    pool: &'a ActiveSessionPool,
    committed: bool,
}

impl Drop for ReplicaSlotReservation<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let mut prev = self.pool.runtime_rss_total_mb.load(Ordering::Acquire);
            while prev > 0 {
                let next = prev.saturating_sub(self.pool.estimated_per_replica_rss_mb);
                if self
                    .pool
                    .runtime_rss_total_mb
                    .compare_exchange_weak(prev, next, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    break;
                }
                prev = self.pool.runtime_rss_total_mb.load(Ordering::Acquire);
            }
            if let Ok(mut st) = self.pool.state.lock() {
                st.total_created = st.total_created.saturating_sub(1);
                st.in_flight = st.in_flight.saturating_sub(1);
                self.pool.cv.notify_one();
            }
        }
    }
}

fn resolve_session_pool_cap(
    provider: ExecutionProviderKind,
    requested_max_replicas: usize,
    tier: DeviceTier,
    logical_cores: u32,
    per_replica_rss_mb: u32,
    rss_budget_mb: u32,
) -> usize {
    let tier_cap = match provider {
        // GPU accelerators handle command queueing on one context without duplicating VRAM weights.
        ExecutionProviderKind::DirectML | ExecutionProviderKind::CoreML => 1,
        ExecutionProviderKind::Cpu | ExecutionProviderKind::Xnnpack => {
            usize::try_from(tier.max_page_workers(logical_cores))
                .unwrap_or(1)
                .clamp(1, 6)
        }
    };
    let desired = if requested_max_replicas > 0 {
        requested_max_replicas.clamp(1, 8)
    } else {
        tier_cap
    };
    let max_by_rss = rss_budget_mb
        .checked_div(per_replica_rss_mb)
        .map_or(desired, |n| usize::try_from(n).unwrap_or(1).max(1));
    desired.min(max_by_rss).max(1)
}

/// Panic-isolated, zero-network ONNX Runtime session manager backed by dynamically loaded `ort`.
pub struct OrtRuntime {
    env: Environment,
    profile: HardwareProfile,
    provider_support: RuntimeProviderSupport,
    disabled_providers: Mutex<HashMap<ExecutionProviderKind, EpFallbackReason>>,
    benchmarked_best_ep: Mutex<Option<ExecutionProviderKind>>,
    default_options: OrtSessionOptions,
    sessions: Mutex<HashMap<SessionId, Arc<ActiveSessionPool>>>,
    total_estimated_rss_mb: Arc<AtomicU32>,
    next_id: AtomicU64,
    library_path: PathBuf,
}

/// Diagnostic snapshot describing ONNX Runtime dynamic-library discovery (`1.1.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrtLibraryProbe {
    /// Resolved path to the ORT shared library if found on disk.
    pub found_path: Option<PathBuf>,
    /// True when Windows sidecar `onnxruntime_providers_shared.dll` is present next to the DLL (always true on non-Windows).
    pub sidecar_present: bool,
    /// Human-readable candidate locations checked (for actionable readiness diagnostics).
    pub searched_locations: Vec<String>,
}

fn platform_native_subdirs() -> &'static [&'static str] {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        &["windows-x86_64"]
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        &["linux-x86_64"]
    }
    #[cfg(target_os = "macos")]
    {
        if cfg!(target_arch = "aarch64") {
            &["macos-arm64", "macos-universal", "macos-x86_64"]
        } else {
            &["macos-x86_64", "macos-universal", "macos-arm64"]
        }
    }
    #[cfg(all(target_os = "android", target_arch = "x86_64"))]
    {
        &["android-x86_64", "android-arm64-v8a"]
    }
    #[cfg(all(target_os = "android", not(target_arch = "x86_64")))]
    {
        &["android-arm64-v8a"]
    }
    #[cfg(target_os = "ios")]
    {
        &["ios-arm64"]
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        target_os = "macos",
        target_os = "android",
        target_os = "ios"
    )))]
    {
        &["unknown"]
    }
}

fn collect_ort_library_candidates(
    explicit_dir: Option<&Path>,
    env_paths: &[PathBuf],
    exe_dir: Option<&Path>,
    lib_name: &str,
    platform_subdir: &str,
) -> Vec<PathBuf> {
    let mut subdirs: Vec<&str> = Vec::new();
    if !platform_subdir.is_empty() {
        subdirs.push(platform_subdir);
    }
    for s in platform_native_subdirs() {
        if !subdirs.contains(s) {
            subdirs.push(s);
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Some(dir) = explicit_dir {
        if dir.is_file() {
            candidates.push(dir.to_path_buf());
        } else {
            candidates.push(dir.join(lib_name));
        }
    }

    for p in env_paths {
        if p.is_file() {
            candidates.push(p.clone());
        } else {
            candidates.push(p.join(lib_name));
        }
    }

    if let Some(exe_dir) = exe_dir {
        candidates.push(exe_dir.join(lib_name));
        candidates.push(exe_dir.join("lib").join(lib_name));
        // iOS/macOS Frameworks bundles (`Runner.app/Frameworks` & `.app/Contents/Frameworks`).
        candidates.push(exe_dir.join("Frameworks").join(lib_name));
        candidates.push(
            exe_dir
                .join("Frameworks")
                .join("onnxruntime.framework")
                .join("onnxruntime"),
        );
        candidates.push(exe_dir.join("../Frameworks").join(lib_name));
        candidates.push(
            exe_dir
                .join("../Frameworks")
                .join("onnxruntime.framework")
                .join("onnxruntime"),
        );
    }

    for prefix in [
        Path::new("."),
        Path::new(".."),
        Path::new("../.."),
        Path::new("../../.."),
    ] {
        candidates.push(prefix.join(lib_name));
        for subdir in &subdirs {
            candidates.push(prefix.join("native_libs").join(subdir).join(lib_name));
        }
    }

    candidates
}

impl OrtRuntime {
    /// Probes ONNX Runtime shared library candidates and reports searched locations + sidecar status (`1.1.1`).
    pub fn locate_library_diagnostics(explicit_dir: Option<&Path>) -> OrtLibraryProbe {
        let lib_name = platform_ort_library_name();
        let env_paths: Vec<PathBuf> = ["DOCINTEL_ORT_PATH", "ORT_DYLIB_PATH"]
            .into_iter()
            .filter_map(|env_key| std::env::var(env_key).ok())
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .collect();
        let exe_path = std::env::current_exe().ok();
        let exe_dir = exe_path.as_deref().and_then(|p| p.parent());
        let candidates = collect_ort_library_candidates(
            explicit_dir,
            &env_paths,
            exe_dir,
            lib_name,
            platform_native_subdir(),
        );
        let found_path = candidates.iter().find(|p| p.is_file()).cloned();
        let sidecar_present = found_path.as_ref().is_some_and(|p| {
            if cfg!(target_os = "windows") {
                p.parent()
                    .map(|dir| dir.join("onnxruntime_providers_shared.dll").is_file())
                    .unwrap_or(false)
            } else {
                true
            }
        });
        let searched_locations = candidates
            .into_iter()
            .take(6)
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        OrtLibraryProbe {
            found_path,
            sidecar_present,
            searched_locations,
        }
    }

    /// Locates the platform ONNX Runtime shared library (`onnxruntime.dll` / `libonnxruntime.so` / `libonnxruntime.dylib` / `onnxruntime.framework`).
    pub fn locate_library(explicit_dir: Option<&Path>) -> Option<PathBuf> {
        Self::locate_library_diagnostics(explicit_dir).found_path
    }

    /// Discovers ONNX Runtime in standard app/native locations and initializes the global runtime.
    pub fn discover() -> DocIntelResult<Self> {
        let path = Self::locate_library(None).ok_or_else(|| {
            ai_err(
                "ORT_LIBRARY_NOT_FOUND",
                format!(
                    "could not locate {} in native_libs/{} or DOCINTEL_ORT_PATH",
                    platform_ort_library_name(),
                    platform_native_subdir()
                ),
            )
        })?;
        Self::from_library_path(&path, OrtSessionOptions::default())
    }

    /// Initializes ONNX Runtime from an explicit `library_path` (once per process) with telemetry disabled.
    pub fn from_library_path(
        library_path: &Path,
        default_options: OrtSessionOptions,
    ) -> DocIntelResult<Self> {
        if !library_path.is_file() {
            return Err(DocIntelError::invalid_input(
                "INVALID_ORT_PATH",
                "specified ONNX Runtime library file does not exist",
            ));
        }

        let env = init_ort_environment(library_path)?;
        let profile = crate::hardware::probe_hardware(&CancelToken::new())?;
        let provider_support = probe_loaded_ort_providers();

        Ok(Self {
            env,
            profile,
            provider_support,
            disabled_providers: Mutex::new(HashMap::new()),
            benchmarked_best_ep: Mutex::new(None),
            default_options,
            sessions: Mutex::new(HashMap::new()),
            total_estimated_rss_mb: Arc::new(AtomicU32::new(0)),
            next_id: AtomicU64::new(1),
            library_path: library_path.to_path_buf(),
        })
    }

    /// Returns compiled execution-provider capabilities queried directly from the loaded ONNX Runtime binary.
    pub fn provider_support(&self) -> RuntimeProviderSupport {
        self.provider_support
    }

    /// Lists execution providers currently auto-disabled after initialization, parity, or warmup failures.
    pub fn disabled_providers(&self) -> Vec<(ExecutionProviderKind, EpFallbackReason)> {
        self.disabled_providers
            .lock()
            .map(|g| g.iter().map(|(&k, v)| (k, v.clone())).collect())
            .unwrap_or_default()
    }

    /// Manually disables or re-enables a hardware execution provider for diagnostic testing or policy control.
    pub fn set_provider_disabled(
        &self,
        provider: ExecutionProviderKind,
        reason: Option<EpFallbackReason>,
    ) {
        if provider == ExecutionProviderKind::Cpu {
            return;
        }
        if let Ok(mut guard) = self.disabled_providers.lock() {
            match reason {
                Some(r) => {
                    guard.insert(provider, r);
                }
                None => {
                    guard.remove(&provider);
                }
            }
        }
    }

    /// Clears all auto-disabled provider flags and cached benchmark winner (`4.2.1`).
    pub fn reset_disabled_providers(&self) {
        if let Ok(mut guard) = self.disabled_providers.lock() {
            guard.clear();
        }
        if let Ok(mut best) = self.benchmarked_best_ep.lock() {
            *best = None;
        }
    }

    /// Returns the fastest parity-verified [`ExecutionProviderKind`] observed by
    /// [`Self::run_ep_micro_benchmark`], if still supported and enabled (`4.2.1`).
    pub fn cached_best_ep(&self) -> Option<ExecutionProviderKind> {
        let candidate = self.benchmarked_best_ep.lock().ok().and_then(|g| *g)?;
        let disabled = self
            .disabled_providers
            .lock()
            .map(|g| g.contains_key(&candidate))
            .unwrap_or(false);
        if disabled {
            return None;
        }
        Some(candidate)
    }

    /// Computes balanced intra-op thread count preventing oversubscription across concurrent workers (`4.2.1`).
    pub fn recommended_intra_threads(&self, power_or_thermal_throttled: bool) -> usize {
        if power_or_thermal_throttled {
            return 1;
        }
        let page_workers = (self
            .profile
            .device_tier
            .max_page_workers(self.profile.logical_cores) as usize)
            .max(1);
        ((self.profile.logical_cores.max(1) as usize) / page_workers).clamp(1, 4)
    }

    /// Evaluates adaptive EP, model accuracy tier, and ORT intra-op threads combining live OS RSS,
    /// power/thermal state, and cached benchmark winner (`4.2.1`).
    pub fn recommend_adaptive_ep_and_tier(
        &self,
        requested_ep: ExecutionProviderPref,
        power_saver_or_serious_thermal: bool,
        live_process_rss_mb: Option<u32>,
        policy: &AdaptiveModelPolicy,
    ) -> (ExecutionProviderPref, ModelTierPref, usize) {
        let mut effective = *policy;
        let resident_or_proc = self
            .estimated_resident_model_rss_mb()
            .max(live_process_rss_mb.unwrap_or(0));
        effective.active_resident_rss_mb = effective.active_resident_rss_mb.max(resident_or_proc);
        let budget = self.profile.peak_rss_budget_mb.max(1);
        let elevated_rss = resident_or_proc.saturating_mul(100) >= budget.saturating_mul(75);

        let throttled = power_saver_or_serious_thermal || elevated_rss;
        let ep = if throttled {
            match requested_ep {
                ExecutionProviderPref::Auto
                | ExecutionProviderPref::DirectML
                | ExecutionProviderPref::CoreML => ExecutionProviderPref::CpuOnly,
                other => other,
            }
        } else if requested_ep == ExecutionProviderPref::Auto {
            match self.cached_best_ep() {
                Some(ExecutionProviderKind::DirectML) => ExecutionProviderPref::DirectML,
                Some(ExecutionProviderKind::CoreML) => ExecutionProviderPref::CoreML,
                Some(ExecutionProviderKind::Xnnpack) => ExecutionProviderPref::Xnnpack,
                Some(ExecutionProviderKind::Cpu) | None => ExecutionProviderPref::Auto,
            }
        } else {
            requested_ep
        };

        let tier = if throttled {
            ModelTierPref::Tiny
        } else {
            select_adaptive_model_candidate(&self.profile, &[], &effective)
                .map(|d| d.selected_tier)
                .unwrap_or_else(|_| recommend_model_tier(&self.profile))
        };
        (ep, tier, self.recommended_intra_threads(throttled))
    }

    /// Returns total estimated runtime RAM (`MiB`) attributed to currently loaded ONNX sessions & pooled replicas.
    pub fn estimated_resident_model_rss_mb(&self) -> u32 {
        self.sessions
            .lock()
            .map(|g| {
                g.values()
                    .map(|pool| {
                        let replicas = pool
                            .state
                            .lock()
                            .map(|st| u32::try_from(st.total_created).unwrap_or(1))
                            .unwrap_or(1);
                        pool.estimated_per_replica_rss_mb.saturating_mul(replicas)
                    })
                    .fold(0u32, u32::saturating_add)
            })
            .unwrap_or(0)
    }

    /// Returns the effective ONNX model RSS limit (`MiB`) enforced for `options`.
    pub fn effective_rss_budget_mb(&self, options: &OrtSessionOptions) -> u32 {
        if options.max_resident_model_rss_mb > 0 {
            options.max_resident_model_rss_mb
        } else {
            self.profile.peak_rss_budget_mb
        }
    }

    /// Recommends the adaptive model tier (`Tiny`/`Standard`/`Accurate`) accounting for current
    /// resident ONNX sessions and `policy` constraints (`REQ-AI-004`).
    pub fn select_adaptive_tier(&self, policy: &AdaptiveModelPolicy) -> ModelTierPref {
        let mut effective = *policy;
        effective.active_resident_rss_mb = effective
            .active_resident_rss_mb
            .max(self.estimated_resident_model_rss_mb());
        select_adaptive_model_candidate(&self.profile, &[], &effective)
            .map(|d| d.selected_tier)
            .unwrap_or_else(|_| recommend_model_tier(&self.profile))
    }

    /// Evaluates concrete model footprint candidates against this host's hardware profile, live
    /// resident ONNX RSS usage, and [`AdaptiveModelPolicy`] (`REQ-AI-004`).
    pub fn select_adaptive_model(
        &self,
        candidates: &[ModelFootprintSpec],
        policy: &AdaptiveModelPolicy,
    ) -> DocIntelResult<AdaptiveSelectionDecision> {
        let mut effective = *policy;
        effective.active_resident_rss_mb = effective
            .active_resident_rss_mb
            .max(self.estimated_resident_model_rss_mb());
        select_adaptive_model_candidate(&self.profile, candidates, &effective)
    }

    /// Returns the filesystem path of the bound ONNX Runtime shared library.
    pub fn library_path(&self) -> &Path {
        &self.library_path
    }

    /// Runs ONNX Runtime's `GraphOptimizationLevel::Level3` graph optimizer cleanly over
    /// `input_model_path`, writes the optimized graph to `optimized_model_path`, and reports
    /// exact node/byte reductions (`REQ-PERF-003`).
    pub fn optimize_model_graph(
        &self,
        input_model_path: &Path,
        optimized_model_path: &Path,
        options: &OrtSessionOptions,
    ) -> DocIntelResult<crate::pruning::OrtOptimizedGraphReport> {
        crate::ep::optimize_onnx_graph_with_ort(
            &self.env,
            input_model_path,
            optimized_model_path,
            &self.profile,
            options,
        )
    }

    /// Loads an ONNX model with explicit [`OrtSessionOptions`] overrides.
    pub fn load_session_with_options(
        &self,
        model: &VerifiedModelRef,
        ep_pref: ExecutionProviderPref,
        options: &OrtSessionOptions,
    ) -> DocIntelResult<SessionId> {
        let outcome =
            self.load_session_with_ep_outcome(model, ep_pref, options, None, &CancelToken::new())?;
        Ok(outcome.session_id)
    }

    /// Loads an ONNX model with explicit EP routing policy, optional warmup parity/latency verification,
    /// deterministic CPU fallback, and full attempt audit trail (`REQ-AI-003`, `REQ-PERF-003`).
    pub fn load_session_with_ep_outcome(
        &self,
        model: &VerifiedModelRef,
        ep_pref: ExecutionProviderPref,
        options: &OrtSessionOptions,
        warmup: Option<&EpWarmupSpec>,
        cancel: &CancelToken,
    ) -> DocIntelResult<EpLoadOutcome> {
        cancel.check("ort_load_ep_start")?;
        if let Some(spec) = warmup {
            spec.validate()?;
        }
        if model.model_id.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_MODEL_ID",
                "model_id must not be empty",
            ));
        }
        let meta =
            fs::metadata(&model.model_path).map_err(|_| DocIntelError::ModelUnavailable {
                model_id: model.model_id.clone(),
            })?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(DocIntelError::invalid_input(
                "EMPTY_ONNX_MODEL",
                "model file must be non-empty regular file",
            ));
        }
        if meta.len() > options.max_model_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_onnx_model_bytes",
                meta.len(),
                options.max_model_bytes,
            ));
        }

        let max_sessions = if options.max_loaded_sessions == 0 {
            default_max_loaded_sessions(self.profile.device_tier)
        } else {
            options.max_loaded_sessions
        };
        let estimated_session_rss_mb = estimate_onnx_runtime_ram_mb(meta.len());
        let rss_budget_mb = self.effective_rss_budget_mb(options);
        {
            let guard = self.sessions.lock().map_err(|_| {
                ai_err("SESSION_LOCK_POISONED", "AI session registry lock poisoned")
            })?;
            if guard.len() >= max_sessions {
                return Err(DocIntelError::limit_exceeded(
                    "max_loaded_onnx_sessions",
                    guard.len() as u64,
                    max_sessions as u64,
                ));
            }
            let current_rss_mb = guard
                .values()
                .map(|pool| {
                    let replicas = pool
                        .state
                        .lock()
                        .map(|st| u32::try_from(st.total_created).unwrap_or(1))
                        .unwrap_or(1);
                    pool.estimated_per_replica_rss_mb.saturating_mul(replicas)
                })
                .fold(0u32, u32::saturating_add);
            let projected_rss_mb = current_rss_mb.saturating_add(estimated_session_rss_mb);
            if projected_rss_mb > rss_budget_mb {
                return Err(DocIntelError::limit_exceeded(
                    "max_onnx_resident_rss_mb",
                    u64::from(projected_rss_mb),
                    u64::from(rss_budget_mb),
                ));
            }
        }

        let intra_threads = if options.intra_threads == 0 {
            self.recommended_intra_threads(false)
        } else {
            options.intra_threads
        };

        let disabled_now: Vec<ExecutionProviderKind> = self
            .disabled_providers
            .lock()
            .map(|g| g.keys().copied().collect())
            .unwrap_or_default();

        let mut plan = plan_ep_candidates(
            ep_pref,
            &self.profile,
            self.provider_support,
            &disabled_now,
            options.auto_fallback_to_cpu,
        );
        if ep_pref == ExecutionProviderPref::Auto {
            if let Some(cached) = self.cached_best_ep() {
                if let Some(pos) = plan.candidates.iter().position(|ep| *ep == cached) {
                    let chosen = plan.candidates.remove(pos);
                    plan.candidates.insert(0, chosen);
                }
            }
        }
        let mut attempts = plan.preflight_skips;

        if !options.auto_fallback_to_cpu
            && plan.accelerator_desired
            && !plan
                .candidates
                .iter()
                .any(|ep| *ep != ExecutionProviderKind::Cpu)
        {
            let reason_detail = attempts
                .iter()
                .map(|a| format!("{:?}: {:?}", a.provider, a.reason))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(ai_err(
                "ORT_EP_UNAVAILABLE",
                format!(
                    "requested execution provider {ep_pref:?} unavailable and auto_fallback_to_cpu=false ({reason_detail})"
                ),
            ));
        }

        let mut selected: Option<(ExecutionProviderKind, Session, Option<EpParityReport>)> = None;
        let mut last_error: Option<DocIntelError> = None;
        let mut last_parity_report: Option<EpParityReport> = None;
        let mut cached_cpu_baseline: Option<(Session, TensorMap, u64)> = None;

        for ep in plan.candidates {
            cancel.check("ort_ep_attempt")?;
            let cand_session_res = if ep == ExecutionProviderKind::Cpu {
                if let Some((cpu_sess, _, _)) = cached_cpu_baseline.take() {
                    Ok(cpu_sess)
                } else {
                    commit_session_for_ep(
                        &self.env,
                        &model.model_path,
                        ep,
                        &self.profile,
                        intra_threads,
                        options,
                    )
                }
            } else {
                commit_session_for_ep(
                    &self.env,
                    &model.model_path,
                    ep,
                    &self.profile,
                    intra_threads,
                    options,
                )
            };

            match cand_session_res {
                Ok(mut candidate_session) => {
                    let cand_in: Vec<TensorSpec> = candidate_session
                        .inputs()
                        .iter()
                        .map(outlet_to_spec)
                        .collect();
                    let cand_out: Vec<TensorSpec> = candidate_session
                        .outputs()
                        .iter()
                        .map(outlet_to_spec)
                        .collect();

                    if ep != ExecutionProviderKind::Cpu {
                        if let Some(spec) = warmup {
                            let (cand_outputs, cand_ns) = benchmark_session_median_ns(
                                &mut candidate_session,
                                &cand_in,
                                &cand_out,
                                &spec.reference_inputs,
                                spec.warmup_runs,
                                spec.bench_runs,
                                cancel,
                            )?;

                            if cached_cpu_baseline.is_none() {
                                let mut cpu_session = commit_session_for_ep(
                                    &self.env,
                                    &model.model_path,
                                    ExecutionProviderKind::Cpu,
                                    &self.profile,
                                    intra_threads,
                                    options,
                                )?;
                                let cpu_in: Vec<TensorSpec> =
                                    cpu_session.inputs().iter().map(outlet_to_spec).collect();
                                let cpu_out: Vec<TensorSpec> =
                                    cpu_session.outputs().iter().map(outlet_to_spec).collect();
                                let (cpu_outputs, cpu_ns) = benchmark_session_median_ns(
                                    &mut cpu_session,
                                    &cpu_in,
                                    &cpu_out,
                                    &spec.reference_inputs,
                                    spec.warmup_runs,
                                    spec.bench_runs,
                                    cancel,
                                )?;
                                cached_cpu_baseline = Some((cpu_session, cpu_outputs, cpu_ns));
                            }

                            let report = {
                                let Some((_, ref cpu_outputs, cpu_ns)) = cached_cpu_baseline else {
                                    return Err(ai_err(
                                        "ORT_CPU_BASELINE_MISSING",
                                        "internal CPU baseline session unavailable",
                                    ));
                                };
                                evaluate_parity_and_speed_gate(
                                    ep,
                                    &cand_outputs,
                                    cpu_outputs,
                                    cand_ns,
                                    cpu_ns,
                                    spec.max_abs_diff_f32,
                                    spec.max_slowdown_ratio,
                                )?
                            };

                            if report.parity_passed && report.faster_than_cpu_gate_passed {
                                attempts.push(EpAttemptRecord {
                                    provider: ep,
                                    selected: true,
                                    reason: None,
                                });
                                selected = Some((ep, candidate_session, Some(report)));
                                break;
                            }

                            let reason = if !report.parity_passed {
                                EpFallbackReason::ParityMismatch {
                                    provider: ep,
                                    max_abs_diff_milli: (report
                                        .max_abs_diff
                                        .clamp(0.0, 1_000_000.0)
                                        * 1000.0)
                                        .round()
                                        as u64,
                                    detail: format!(
                                        "mismatched outputs: {}",
                                        report.mismatched_outputs.join(", ")
                                    ),
                                }
                            } else {
                                EpFallbackReason::SlowerThanCpu {
                                    provider: ep,
                                    ep_median_ns: report.candidate_median_ns,
                                    cpu_median_ns: report.cpu_median_ns,
                                }
                            };
                            self.set_provider_disabled(ep, Some(reason.clone()));
                            attempts.push(EpAttemptRecord {
                                provider: ep,
                                selected: false,
                                reason: Some(reason),
                            });
                            last_parity_report = Some(report);
                            drop(candidate_session);

                            if !options.auto_fallback_to_cpu {
                                return Err(ai_err(
                                    "ORT_EP_GATE_FAILED",
                                    format!("provider {ep:?} failed parity/latency warmup gate"),
                                ));
                            }
                            continue;
                        }
                    }

                    attempts.push(EpAttemptRecord {
                        provider: ep,
                        selected: true,
                        reason: None,
                    });
                    selected = Some((
                        ep,
                        candidate_session,
                        if ep == ExecutionProviderKind::Cpu {
                            last_parity_report.take()
                        } else {
                            None
                        },
                    ));
                    break;
                }
                Err(err) => {
                    if ep != ExecutionProviderKind::Cpu {
                        let reason = EpFallbackReason::RegistrationOrInitFailed {
                            provider: ep,
                            detail: err.to_string(),
                        };
                        self.set_provider_disabled(ep, Some(reason.clone()));
                        attempts.push(EpAttemptRecord {
                            provider: ep,
                            selected: false,
                            reason: Some(reason),
                        });
                    }
                    last_error = Some(err);
                    if !options.auto_fallback_to_cpu {
                        break;
                    }
                }
            }
        }

        let (active_provider, session, parity_report) = match selected {
            Some(found) => found,
            None => {
                return Err(last_error.unwrap_or_else(|| {
                    ai_err(
                        "ORT_EP_NONE_SELECTED",
                        "no ONNX execution provider succeeded",
                    )
                }));
            }
        };

        let input_specs: Vec<TensorSpec> = session.inputs().iter().map(outlet_to_spec).collect();
        let output_specs: Vec<TensorSpec> = session.outputs().iter().map(outlet_to_spec).collect();

        let session_id = SessionId(self.next_id.fetch_add(1, Ordering::AcqRel));
        let max_replicas = resolve_session_pool_cap(
            active_provider,
            options.max_pool_replicas,
            self.profile.device_tier,
            self.profile.logical_cores,
            estimated_session_rss_mb,
            rss_budget_mb,
        );
        let pool = Arc::new(ActiveSessionPool {
            model_id: model.model_id.clone(),
            model_path: model.model_path.clone(),
            active_provider,
            input_specs,
            output_specs,
            estimated_per_replica_rss_mb: estimated_session_rss_mb,
            max_replicas,
            rss_budget_mb,
            intra_threads,
            profile: self.profile.clone(),
            session_options: *options,
            runtime_rss_total_mb: Arc::clone(&self.total_estimated_rss_mb),
            state: Mutex::new(SessionPoolState {
                idle: vec![session],
                total_created: 1,
                in_flight: 0,
                peak_concurrent_in_flight: 0,
                pool_hits: 0,
                replicas_created: 1,
            }),
            cv: Condvar::new(),
        });

        let mut guard = self
            .sessions
            .lock()
            .map_err(|_| ai_err("SESSION_LOCK_POISONED", "AI session registry lock poisoned"))?;
        guard.insert(session_id, pool);
        self.total_estimated_rss_mb
            .fetch_add(estimated_session_rss_mb, Ordering::AcqRel);

        let fell_back_to_cpu =
            plan.accelerator_desired && active_provider == ExecutionProviderKind::Cpu;

        Ok(EpLoadOutcome {
            session_id,
            active_provider,
            fell_back_to_cpu,
            attempts,
            parity_report,
        })
    }

    /// Benchmarks an already-loaded session against an isolated deterministic CPU session on the same
    /// model and returns numerical parity + median latency telemetry (`REQ-AI-003`, `REQ-PERF-003`).
    pub fn verify_session_parity(
        &self,
        session_id: SessionId,
        model: &VerifiedModelRef,
        warmup: &EpWarmupSpec,
        cancel: &CancelToken,
    ) -> DocIntelResult<EpParityReport> {
        cancel.check("ort_parity_start")?;
        warmup.validate()?;
        if !model.model_path.is_file() {
            return Err(DocIntelError::ModelUnavailable {
                model_id: model.model_id.clone(),
            });
        }

        let pool = self.get_session_pool(session_id)?;
        let (candidate_provider, cand_outputs, cand_ns, cand_in, cand_out) = {
            let mut lease = self.checkout_pooled_session(&pool, cancel)?;
            let cand_in = pool.input_specs.clone();
            let cand_out = pool.output_specs.clone();
            let sess = lease
                .session
                .as_mut()
                .ok_or_else(|| ai_err("SESSION_LEASE_EMPTY", "checked out ORT session empty"))?;
            let (out, ns) = benchmark_session_median_ns(
                sess,
                &cand_in,
                &cand_out,
                &warmup.reference_inputs,
                warmup.warmup_runs,
                warmup.bench_runs,
                cancel,
            )?;
            (pool.active_provider, out, ns, cand_in, cand_out)
        };

        let intra_threads = self
            .profile
            .device_tier
            .max_page_workers(self.profile.logical_cores) as usize;
        let mut cpu_session = commit_session_for_ep(
            &self.env,
            &model.model_path,
            ExecutionProviderKind::Cpu,
            &self.profile,
            intra_threads,
            &self.default_options,
        )?;
        let (cpu_outputs, cpu_ns) = benchmark_session_median_ns(
            &mut cpu_session,
            &cand_in,
            &cand_out,
            &warmup.reference_inputs,
            warmup.warmup_runs,
            warmup.bench_runs,
            cancel,
        )?;

        evaluate_parity_and_speed_gate(
            candidate_provider,
            &cand_outputs,
            &cpu_outputs,
            cand_ns,
            cpu_ns,
            warmup.max_abs_diff_f32,
            warmup.max_slowdown_ratio,
        )
    }

    /// Returns metadata descriptors (inputs, outputs, active EP) for a loaded session.
    pub fn session_descriptor(&self, session_id: SessionId) -> DocIntelResult<SessionDescriptor> {
        let pool = self.get_session_pool(session_id)?;
        Ok(SessionDescriptor {
            session_id,
            model_id: pool.model_id.clone(),
            active_provider: pool.active_provider,
            inputs: pool.input_specs.clone(),
            outputs: pool.output_specs.clone(),
        })
    }

    /// Returns pool concurrency/hit telemetry for `session_id` (`8.1.1`).
    pub fn session_pool_stats(&self, session_id: SessionId) -> DocIntelResult<OrtSessionPoolStats> {
        let pool = self.get_session_pool(session_id)?;
        let st = pool
            .state
            .lock()
            .map_err(|_| ai_err("SESSION_LOCK_POISONED", "session pool mutex poisoned"))?;
        Ok(OrtSessionPoolStats {
            session_id,
            model_id: pool.model_id.clone(),
            active_provider: pool.active_provider,
            active_replicas: st.total_created,
            max_replicas: pool.max_replicas,
            in_flight: st.in_flight,
            peak_concurrent_in_flight: st.peak_concurrent_in_flight,
            pool_hits: st.pool_hits,
            replicas_created: st.replicas_created,
            estimated_total_rss_mb: pool
                .estimated_per_replica_rss_mb
                .saturating_mul(u32::try_from(st.total_created).unwrap_or(1)),
        })
    }

    /// Pre-warms additional idle session replicas for `session_id` up to `desired_replicas`
    /// while obeying pool cap and RSS budget (`8.1.1`). Returns total active replicas in the pool.
    pub fn prewarm_session_replicas(
        &self,
        session_id: SessionId,
        desired_replicas: usize,
        cancel: &CancelToken,
    ) -> DocIntelResult<usize> {
        cancel.check("ort_prewarm_pool")?;
        let pool = self.get_session_pool(session_id)?;
        let target = desired_replicas.max(1).min(pool.max_replicas);
        loop {
            cancel.check("ort_prewarm_loop")?;
            let can_reserve = {
                let mut st = pool
                    .state
                    .lock()
                    .map_err(|_| ai_err("SESSION_LOCK_POISONED", "session pool mutex poisoned"))?;
                if st.total_created >= target {
                    return Ok(st.total_created);
                }
                if !self.try_reserve_replica_rss(&pool) {
                    return Ok(st.total_created);
                }
                st.total_created += 1;
                st.in_flight += 1;
                true
            };
            if !can_reserve {
                break;
            }
            let mut reservation = ReplicaSlotReservation {
                pool: &pool,
                committed: false,
            };
            let new_sess = commit_session_for_ep(
                &self.env,
                &pool.model_path,
                pool.active_provider,
                &pool.profile,
                pool.intra_threads,
                &pool.session_options,
            )?;
            reservation.committed = true;
            let mut st = pool
                .state
                .lock()
                .map_err(|_| ai_err("SESSION_LOCK_POISONED", "session pool mutex poisoned"))?;
            st.replicas_created = st.replicas_created.saturating_add(1);
            st.in_flight = st.in_flight.saturating_sub(1);
            st.idle.push(new_sess);
            pool.cv.notify_one();
        }
        Ok(1)
    }

    /// Returns total instantiated ORT session replicas across all active pools.
    pub fn total_active_pool_replicas(&self) -> usize {
        self.sessions
            .lock()
            .map(|g| {
                g.values()
                    .map(|p| p.state.lock().map(|s| s.total_created).unwrap_or(1))
                    .sum()
            })
            .unwrap_or(0)
    }

    /// Returns count of currently resident ONNX logical sessions.
    pub fn active_session_count(&self) -> usize {
        self.sessions.lock().map(|g| g.len()).unwrap_or(0)
    }

    /// Executes a ~1-second hardware Execution Provider micro-benchmark comparing deterministic CPU
    /// execution against host-supported accelerators (`DirectML`, `CoreML`, `XNNPACK`) via
    /// [`EpWarmupSpec`] latency & parity verification (`v1.1-2.3.1`, `REQ-AI-003`, `REQ-PERF-003`).
    pub fn run_ep_micro_benchmark(
        &self,
        requested_ep: ExecutionProviderPref,
        warmup_override: Option<&EpWarmupSpec>,
        cancel: &CancelToken,
    ) -> DocIntelResult<EpMicroBenchmarkReport> {
        cancel.check("ep_micro_bench_start")?;
        let started_at = Instant::now();
        const SOFT_BUDGET_MS: u128 = 900;

        const PROBE_ROWS: usize = 128;
        const PROBE_INNER: usize = 256;
        const PROBE_COLS: usize = 256;

        let default_spec;
        let warmup = match warmup_override {
            Some(custom) => {
                custom.validate()?;
                custom
            }
            None => {
                let mut ref_inputs = TensorMap::new();
                let x_vals: Vec<f32> = (0..(PROBE_ROWS * PROBE_INNER))
                    .map(|idx| ((idx % 29) as f32 - 14.0) * 0.03125)
                    .collect();
                ref_inputs.insert(
                    "X".to_string(),
                    TensorValue::from_f32(&[PROBE_ROWS, PROBE_INNER], x_vals)?,
                );
                default_spec = EpWarmupSpec {
                    reference_inputs: ref_inputs,
                    warmup_runs: 2,
                    bench_runs: 10,
                    max_abs_diff_f32: 1e-3,
                    max_slowdown_ratio: 1.05,
                };
                &default_spec
            }
        };

        let onnx_bytes = build_ep_micro_probe_onnx(PROBE_ROWS, PROBE_INNER, PROBE_COLS);
        let probe_file = TempProbeOnnxFile::write_unique(&onnx_bytes)?;
        let model_path = probe_file.path();

        let intra_threads = self
            .profile
            .device_tier
            .max_page_workers(self.profile.logical_cores) as usize;

        let mut cpu_session = commit_session_for_ep(
            &self.env,
            model_path,
            ExecutionProviderKind::Cpu,
            &self.profile,
            intra_threads,
            &self.default_options,
        )?;
        let cpu_in: Vec<TensorSpec> = cpu_session.inputs().iter().map(outlet_to_spec).collect();
        let cpu_out: Vec<TensorSpec> = cpu_session.outputs().iter().map(outlet_to_spec).collect();
        let (cpu_outputs, cpu_ns) = benchmark_session_median_ns(
            &mut cpu_session,
            &cpu_in,
            &cpu_out,
            &warmup.reference_inputs,
            warmup.warmup_runs,
            warmup.bench_runs,
            cancel,
        )?;
        drop(cpu_session);

        let cpu_us = (cpu_ns / 1_000).max(1);
        let mut candidates = vec![EpMicroBenchmarkEntry {
            provider: ExecutionProviderKind::Cpu,
            available_on_host: true,
            executed: true,
            selected: false,
            median_ns: cpu_ns,
            median_us: cpu_us,
            speedup_vs_cpu: 1.0,
            parity_passed: true,
            max_abs_diff: 0.0,
            status_note: "Deterministic CPU reference baseline".to_string(),
        }];

        let disabled_now: Vec<ExecutionProviderKind> = self
            .disabled_providers
            .lock()
            .map(|g| g.keys().copied().collect())
            .unwrap_or_default();

        for ep in [
            ExecutionProviderKind::DirectML,
            ExecutionProviderKind::CoreML,
            ExecutionProviderKind::Xnnpack,
        ] {
            cancel.check("ep_micro_bench_candidate")?;
            let host_ok = hardware_supports_ep(&self.profile, ep);
            let ort_ok = self.provider_support.supports(ep);

            if !host_ok {
                candidates.push(EpMicroBenchmarkEntry {
                    provider: ep,
                    available_on_host: false,
                    executed: false,
                    selected: false,
                    median_ns: 0,
                    median_us: 0,
                    speedup_vs_cpu: 0.0,
                    parity_passed: true,
                    max_abs_diff: 0.0,
                    status_note: format!(
                        "Skipped: {} not supported on host OS/hardware",
                        ep.as_label()
                    ),
                });
                continue;
            }
            if !ort_ok {
                candidates.push(EpMicroBenchmarkEntry {
                    provider: ep,
                    available_on_host: false,
                    executed: false,
                    selected: false,
                    median_ns: 0,
                    median_us: 0,
                    speedup_vs_cpu: 0.0,
                    parity_passed: true,
                    max_abs_diff: 0.0,
                    status_note: format!(
                        "Skipped: {} backend absent in bundled ORT runtime",
                        ep.as_label()
                    ),
                });
                continue;
            }
            if disabled_now.contains(&ep) {
                candidates.push(EpMicroBenchmarkEntry {
                    provider: ep,
                    available_on_host: true,
                    executed: false,
                    selected: false,
                    median_ns: 0,
                    median_us: 0,
                    speedup_vs_cpu: 0.0,
                    parity_passed: false,
                    max_abs_diff: 0.0,
                    status_note: format!(
                        "Skipped: {} auto-disabled in current session",
                        ep.as_label()
                    ),
                });
                continue;
            }
            if started_at.elapsed().as_millis() >= SOFT_BUDGET_MS {
                candidates.push(EpMicroBenchmarkEntry {
                    provider: ep,
                    available_on_host: true,
                    executed: false,
                    selected: false,
                    median_ns: 0,
                    median_us: 0,
                    speedup_vs_cpu: 0.0,
                    parity_passed: true,
                    max_abs_diff: 0.0,
                    status_note: "Skipped: 1-second micro-benchmark wall budget reached"
                        .to_string(),
                });
                continue;
            }

            match commit_session_for_ep(
                &self.env,
                model_path,
                ep,
                &self.profile,
                intra_threads,
                &self.default_options,
            ) {
                Ok(mut cand_session) => {
                    let cand_in: Vec<TensorSpec> =
                        cand_session.inputs().iter().map(outlet_to_spec).collect();
                    let cand_out: Vec<TensorSpec> =
                        cand_session.outputs().iter().map(outlet_to_spec).collect();
                    let bench_res = benchmark_session_median_ns(
                        &mut cand_session,
                        &cand_in,
                        &cand_out,
                        &warmup.reference_inputs,
                        warmup.warmup_runs,
                        warmup.bench_runs,
                        cancel,
                    );
                    drop(cand_session);
                    match bench_res {
                        Ok((cand_outputs, cand_ns)) => {
                            let parity = evaluate_parity_and_speed_gate(
                                ep,
                                &cand_outputs,
                                &cpu_outputs,
                                cand_ns,
                                cpu_ns,
                                warmup.max_abs_diff_f32,
                                warmup.max_slowdown_ratio,
                            )?;
                            let note = if !parity.parity_passed {
                                format!(
                                    "Parity drift (max diff {:.2e}); CPU preferred",
                                    parity.max_abs_diff
                                )
                            } else if parity.speedup_vs_cpu >= 1.0 {
                                format!("{:.2}x vs CPU · parity OK", parity.speedup_vs_cpu)
                            } else {
                                format!(
                                    "{:.2}x vs CPU (CPU faster for micro-op)",
                                    parity.speedup_vs_cpu
                                )
                            };
                            candidates.push(EpMicroBenchmarkEntry {
                                provider: ep,
                                available_on_host: true,
                                executed: true,
                                selected: false,
                                median_ns: cand_ns,
                                median_us: (cand_ns / 1_000).max(1),
                                speedup_vs_cpu: parity.speedup_vs_cpu,
                                parity_passed: parity.parity_passed,
                                max_abs_diff: parity.max_abs_diff,
                                status_note: note,
                            });
                        }
                        Err(err) => {
                            candidates.push(EpMicroBenchmarkEntry {
                                provider: ep,
                                available_on_host: true,
                                executed: false,
                                selected: false,
                                median_ns: 0,
                                median_us: 0,
                                speedup_vs_cpu: 0.0,
                                parity_passed: false,
                                max_abs_diff: 0.0,
                                status_note: format!(
                                    "Execution failed ({err}); CPU fallback active"
                                ),
                            });
                        }
                    }
                }
                Err(err) => {
                    candidates.push(EpMicroBenchmarkEntry {
                        provider: ep,
                        available_on_host: true,
                        executed: false,
                        selected: false,
                        median_ns: 0,
                        median_us: 0,
                        speedup_vs_cpu: 0.0,
                        parity_passed: false,
                        max_abs_diff: 0.0,
                        status_note: format!("Init unavailable ({err}); CPU fallback active"),
                    });
                }
            }
        }

        let mut best_ep = ExecutionProviderKind::Cpu;
        let mut best_ns = cpu_ns;
        for entry in &candidates {
            if entry.executed && entry.parity_passed && entry.median_ns < best_ns {
                best_ns = entry.median_ns;
                best_ep = entry.provider;
            }
        }
        for entry in &mut candidates {
            entry.selected = entry.provider == best_ep && entry.executed;
        }
        if let Ok(mut best_slot) = self.benchmarked_best_ep.lock() {
            *best_slot = Some(best_ep);
        }

        Ok(EpMicroBenchmarkReport {
            requested_ep,
            best_ep,
            cpu_median_ns: cpu_ns,
            cpu_median_us: cpu_us,
            total_elapsed_ms: started_at.elapsed().as_secs_f64() * 1000.0,
            warmup_runs: warmup.warmup_runs,
            bench_runs: warmup.bench_runs,
            candidates,
        })
    }

    fn get_session_pool(&self, session_id: SessionId) -> DocIntelResult<Arc<ActiveSessionPool>> {
        let guard = self
            .sessions
            .lock()
            .map_err(|_| ai_err("SESSION_LOCK_POISONED", "AI session registry lock poisoned"))?;
        guard.get(&session_id).map(Arc::clone).ok_or_else(|| {
            ai_err(
                "SESSION_NOT_FOUND",
                format!("unknown session id {}", session_id.0),
            )
        })
    }

    fn try_reserve_replica_rss(&self, pool: &ActiveSessionPool) -> bool {
        let cost = pool.estimated_per_replica_rss_mb;
        if cost == 0 {
            return true;
        }
        let mut cur = self.total_estimated_rss_mb.load(Ordering::Acquire);
        loop {
            let next = cur.saturating_add(cost);
            if next > pool.rss_budget_mb {
                return false;
            }
            match self.total_estimated_rss_mb.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    fn checkout_pooled_session<'a>(
        &self,
        pool: &'a ActiveSessionPool,
        cancel: &CancelToken,
    ) -> DocIntelResult<PooledSessionLease<'a>> {
        {
            let mut st = pool
                .state
                .lock()
                .map_err(|_| ai_err("SESSION_LOCK_POISONED", "session pool mutex poisoned"))?;
            loop {
                cancel.check("ort_pool_checkout")?;
                if let Some(sess) = st.idle.pop() {
                    st.in_flight = st.in_flight.saturating_add(1);
                    st.peak_concurrent_in_flight = st.peak_concurrent_in_flight.max(st.in_flight);
                    st.pool_hits = st.pool_hits.saturating_add(1);
                    return Ok(PooledSessionLease {
                        pool,
                        session: Some(sess),
                    });
                }
                if st.total_created < pool.max_replicas && self.try_reserve_replica_rss(pool) {
                    st.total_created = st.total_created.saturating_add(1);
                    st.in_flight = st.in_flight.saturating_add(1);
                    st.peak_concurrent_in_flight = st.peak_concurrent_in_flight.max(st.in_flight);
                    break;
                }
                st = pool
                    .cv
                    .wait(st)
                    .map_err(|_| ai_err("SESSION_LOCK_POISONED", "session pool mutex poisoned"))?;
            }
        }

        let mut reservation = ReplicaSlotReservation {
            pool,
            committed: false,
        };
        let new_sess = commit_session_for_ep(
            &self.env,
            &pool.model_path,
            pool.active_provider,
            &pool.profile,
            pool.intra_threads,
            &pool.session_options,
        )?;
        reservation.committed = true;
        if let Ok(mut st) = pool.state.lock() {
            st.replicas_created = st.replicas_created.saturating_add(1);
        }
        Ok(PooledSessionLease {
            pool,
            session: Some(new_sess),
        })
    }
}

impl InferenceRuntime for OrtRuntime {
    fn hardware_profile(&self) -> HardwareProfile {
        self.profile.clone()
    }

    fn load_session(
        &self,
        model: &VerifiedModelRef,
        ep_pref: ExecutionProviderPref,
    ) -> DocIntelResult<SessionId> {
        self.load_session_with_options(model, ep_pref, &self.default_options)
    }

    fn describe_session(&self, session_id: SessionId) -> DocIntelResult<SessionDescriptor> {
        self.session_descriptor(session_id)
    }

    fn run(
        &self,
        session_id: SessionId,
        inputs: TensorMap,
        cancel: &CancelToken,
    ) -> DocIntelResult<TensorMap> {
        cancel.check("ort_run_start")?;
        if inputs.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_TENSOR_INPUTS",
                "at least one named input tensor is required",
            ));
        }

        let pool = self.get_session_pool(session_id)?;
        validate_inputs_against_specs(&inputs, &pool.input_specs)?;

        cancel.check("ort_before_session_run")?;
        let mut lease = self.checkout_pooled_session(&pool, cancel)?;
        let sess = lease
            .session
            .as_mut()
            .ok_or_else(|| ai_err("SESSION_LEASE_EMPTY", "checked out ORT session empty"))?;
        let outputs_map = run_session_once(sess, &pool.output_specs, &inputs)?;

        cancel.check("ort_run_complete")?;
        Ok(outputs_map)
    }

    fn unload_session(&self, session_id: SessionId) -> DocIntelResult<()> {
        let removed = {
            let mut guard = self.sessions.lock().map_err(|_| {
                ai_err("SESSION_LOCK_POISONED", "AI session registry lock poisoned")
            })?;
            guard.remove(&session_id).ok_or_else(|| {
                ai_err(
                    "SESSION_NOT_FOUND",
                    format!("unknown session id {}", session_id.0),
                )
            })?
        };
        let released_mb = removed
            .state
            .lock()
            .map(|st| {
                removed
                    .estimated_per_replica_rss_mb
                    .saturating_mul(u32::try_from(st.total_created).unwrap_or(1))
            })
            .unwrap_or(removed.estimated_per_replica_rss_mb);
        let mut cur = self.total_estimated_rss_mb.load(Ordering::Acquire);
        while cur > 0 {
            let next = cur.saturating_sub(released_mb);
            if self
                .total_estimated_rss_mb
                .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
            cur = self.total_estimated_rss_mb.load(Ordering::Acquire);
        }
        Ok(())
    }

    fn prewarm_session_replicas(
        &self,
        session: SessionId,
        desired_replicas: usize,
        cancel: &CancelToken,
    ) -> DocIntelResult<usize> {
        OrtRuntime::prewarm_session_replicas(self, session, desired_replicas, cancel)
    }
}

fn init_ort_environment(library_path: &Path) -> DocIntelResult<Environment> {
    if let Some(existing) = ORT_ENV_SINGLETON.get() {
        return Ok(existing.clone());
    }

    let _init_guard = ORT_INIT_MUTEX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    if let Some(existing) = ORT_ENV_SINGLETON.get() {
        return Ok(existing.clone());
    }

    let path = library_path.to_path_buf();
    let created = panic::catch_unwind(AssertUnwindSafe(|| -> DocIntelResult<Environment> {
        let builder =
            ort::init_from(&path).map_err(|e| ai_err("ORT_DYLIB_LOAD_FAILED", e.to_string()))?;
        builder
            .with_name("docintel-ai")
            .with_telemetry(false)
            .build()
            .map_err(|e| ai_err("ORT_ENV_INIT_FAILED", e.to_string()))
    }))
    .map_err(|_| ai_err("ORT_ENV_INIT_PANIC", "ONNX Runtime env init panicked"))??;

    let _ = ORT_ENV_SINGLETON.set(created.clone());
    Ok(ORT_ENV_SINGLETON.get().cloned().unwrap_or(created))
}

fn outlet_to_spec(outlet: &Outlet) -> TensorSpec {
    let (element_type, shape_dims) = match outlet.dtype() {
        ValueType::Tensor { ty, shape, .. } => {
            let dims = shape
                .iter()
                .map(|&d| if d >= 0 { Some(d as usize) } else { None })
                .collect();
            (map_ort_element_type(*ty), dims)
        }
        _ => (None, Vec::new()),
    };
    TensorSpec {
        name: outlet.name().to_string(),
        element_type,
        shape_dims,
    }
}

fn map_ort_element_type(ty: TensorElementType) -> Option<TensorDataType> {
    match ty {
        TensorElementType::Float32 => Some(TensorDataType::Float32),
        TensorElementType::Int64 => Some(TensorDataType::Int64),
        TensorElementType::Uint8 => Some(TensorDataType::Uint8),
        _ => None,
    }
}

const fn platform_ort_library_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "onnxruntime.dll"
    }
    #[cfg(target_os = "macos")]
    {
        "libonnxruntime.dylib"
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        "libonnxruntime.so"
    }
}

const fn platform_native_subdir() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(target_os = "macos")]
    {
        "macos-universal"
    }
    #[cfg(all(target_os = "android", target_arch = "x86_64"))]
    {
        "android-x86_64"
    }
    #[cfg(all(target_os = "android", not(target_arch = "x86_64")))]
    {
        "android-arm64-v8a"
    }
    #[cfg(target_os = "ios")]
    {
        "ios-arm64"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        target_os = "macos",
        target_os = "android",
        target_os = "ios"
    )))]
    {
        "unknown"
    }
}

/// Per-EP micro-benchmark latency & parity entry (`v1.1-2.3.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpMicroBenchmarkEntry {
    /// Execution provider evaluated (`CPU`, `DirectML`, `CoreML`, `XNNPACK`).
    pub provider: ExecutionProviderKind,
    /// True when both host hardware/OS and bundled ORT binary support this EP.
    pub available_on_host: bool,
    /// True when a real ONNX warmup + timed pass executed cleanly.
    pub executed: bool,
    /// True when this EP produced the fastest parity-validated latency.
    pub selected: bool,
    /// Median inference pass duration (`ns`), or `0` if skipped.
    pub median_ns: u64,
    /// Median inference pass duration (`us`, rounded/min `1` when executed).
    pub median_us: u64,
    /// Measured speedup multiplier vs CPU (`1.0` for CPU).
    pub speedup_vs_cpu: f32,
    /// Numerical parity status vs deterministic CPU execution.
    pub parity_passed: bool,
    /// Maximum float32 element-wise drift vs CPU (`0.0` when identical/skipped).
    pub max_abs_diff: f32,
    /// Concise human-readable status / fallback explanation.
    pub status_note: String,
}

/// Complete 1-second hardware Execution Provider micro-benchmark result (`v1.1-2.3.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpMicroBenchmarkReport {
    /// Active preference configured before the benchmark ran.
    pub requested_ep: ExecutionProviderPref,
    /// Fastest parity-validated Execution Provider on this host.
    pub best_ep: ExecutionProviderKind,
    /// Reference CPU median latency (`ns`).
    pub cpu_median_ns: u64,
    /// Reference CPU median latency (`us`).
    pub cpu_median_us: u64,
    /// Total wall-clock elapsed time (`ms`).
    pub total_elapsed_ms: f64,
    /// Warmup passes executed per EP.
    pub warmup_runs: usize,
    /// Timed passes executed per EP.
    pub bench_runs: usize,
    /// Ordered candidate EP measurements (`CPU`, `DirectML`, `CoreML`, `XNNPACK`).
    pub candidates: Vec<EpMicroBenchmarkEntry>,
}

struct TempProbeOnnxFile(PathBuf);

impl TempProbeOnnxFile {
    fn write_unique(bytes: &[u8]) -> DocIntelResult<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "docintel_ep_probe_{}_{nanos}.onnx",
            std::process::id()
        ));
        fs::write(&path, bytes).map_err(|e| {
            ai_err(
                "EP_PROBE_WRITE_FAILED",
                format!("cannot write temporary ONNX probe: {e}"),
            )
        })?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempProbeOnnxFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl ExecutionProviderKind {
    /// Human-readable canonical provider label (`CPU`, `DirectML`, `CoreML`, `XNNPACK`).
    pub const fn as_label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::DirectML => "DirectML",
            Self::CoreML => "CoreML",
            Self::Xnnpack => "XNNPACK",
        }
    }

    /// Settings preference slug (`cpu`, `directml`, `coreml`, `xnnpack`).
    pub const fn as_pref_slug(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::DirectML => "directml",
            Self::CoreML => "coreml",
            Self::Xnnpack => "xnnpack",
        }
    }
}

fn encode_varint(buf: &mut Vec<u8>, mut val: u64) {
    loop {
        let byte = (val & 0x7f) as u8;
        val >>= 7;
        if val == 0 {
            buf.push(byte);
            break;
        }
        buf.push(byte | 0x80);
    }
}

fn encode_bytes_field(buf: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    encode_varint(buf, u64::from((field << 3) | 2));
    encode_varint(buf, bytes.len() as u64);
    buf.extend_from_slice(bytes);
}

fn encode_varint_field(buf: &mut Vec<u8>, field: u32, val: u64) {
    encode_varint(buf, u64::from(field << 3));
    encode_varint(buf, val);
}

fn encode_f32_tensor_proto(name: &str, dims: &[u64], values: &[f32]) -> Vec<u8> {
    let mut msg = Vec::new();
    for &d in dims {
        encode_varint_field(&mut msg, 1, d);
    }
    encode_varint_field(&mut msg, 2, 1); // FLOAT
    let mut raw = Vec::with_capacity(values.len() * 4);
    for &v in values {
        raw.extend_from_slice(&v.to_le_bytes());
    }
    encode_bytes_field(&mut msg, 8, name.as_bytes());
    encode_bytes_field(&mut msg, 9, &raw);
    msg
}

fn encode_value_info_f32(name: &str, dims: &[u64]) -> Vec<u8> {
    let mut shape = Vec::new();
    for &d in dims {
        let mut dim_msg = Vec::new();
        encode_varint_field(&mut dim_msg, 1, d);
        encode_bytes_field(&mut shape, 1, &dim_msg);
    }
    let mut tensor_type = Vec::new();
    encode_varint_field(&mut tensor_type, 1, 1); // FLOAT
    encode_bytes_field(&mut tensor_type, 2, &shape);

    let mut type_proto = Vec::new();
    encode_bytes_field(&mut type_proto, 1, &tensor_type);

    let mut vi = Vec::new();
    encode_bytes_field(&mut vi, 1, name.as_bytes());
    encode_bytes_field(&mut vi, 2, &type_proto);
    vi
}

fn encode_node(inputs: &[&str], outputs: &[&str], op_type: &str) -> Vec<u8> {
    let mut node = Vec::new();
    for &inp in inputs {
        encode_bytes_field(&mut node, 1, inp.as_bytes());
    }
    for &out in outputs {
        encode_bytes_field(&mut node, 2, out.as_bytes());
    }
    encode_bytes_field(&mut node, 4, op_type.as_bytes());
    node
}

/// Builds a pure-Rust deterministic opset-17 `MatMul -> Add` ONNX benchmark graph (`Y = X * W + B`).
fn build_ep_micro_probe_onnx(rows: usize, inner: usize, cols: usize) -> Vec<u8> {
    let matmul_node = encode_node(&["X", "W"], &["MM"], "MatMul");
    let add_node = encode_node(&["MM", "B"], &["Y"], "Add");

    let w_vals: Vec<f32> = (0..(inner * cols))
        .map(|i| (((i % 23) as f32) - 11.0) * 0.0078125)
        .collect();
    let b_vals: Vec<f32> = (0..cols)
        .map(|i| (((i % 13) as f32) - 6.0) * 0.015625)
        .collect();

    let w_init = encode_f32_tensor_proto("W", &[inner as u64, cols as u64], &w_vals);
    let b_init = encode_f32_tensor_proto("B", &[1, cols as u64], &b_vals);
    let x_vi = encode_value_info_f32("X", &[rows as u64, inner as u64]);
    let y_vi = encode_value_info_f32("Y", &[rows as u64, cols as u64]);

    let mut graph = Vec::new();
    encode_bytes_field(&mut graph, 1, &matmul_node);
    encode_bytes_field(&mut graph, 1, &add_node);
    encode_bytes_field(&mut graph, 2, b"docintel_ep_micro_probe");
    encode_bytes_field(&mut graph, 5, &w_init);
    encode_bytes_field(&mut graph, 5, &b_init);
    encode_bytes_field(&mut graph, 11, &x_vi);
    encode_bytes_field(&mut graph, 12, &y_vi);

    let mut opset = Vec::new();
    encode_bytes_field(&mut opset, 1, b"");
    encode_varint_field(&mut opset, 2, 17);

    let mut model = Vec::new();
    encode_varint_field(&mut model, 1, 8);
    encode_bytes_field(&mut model, 8, &opset);
    encode_bytes_field(&mut model, 7, &graph);
    model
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
    use crate::types::ModelTierPref;
    use tempfile::tempdir;

    fn build_affine_mul_add_onnx() -> Vec<u8> {
        let mul_node = encode_node(&["X", "W"], &["T"], "Mul");
        let add_node = encode_node(&["T", "B"], &["Y"], "Add");
        let w_init = encode_f32_tensor_proto("W", &[1, 2], &[2.0, -3.0]);
        let b_init = encode_f32_tensor_proto("B", &[1, 2], &[1.5, 4.0]);
        let x_vi = encode_value_info_f32("X", &[1, 2]);
        let y_vi = encode_value_info_f32("Y", &[1, 2]);

        let mut graph = Vec::new();
        encode_bytes_field(&mut graph, 1, &mul_node);
        encode_bytes_field(&mut graph, 1, &add_node);
        encode_bytes_field(&mut graph, 2, b"docintel_affine_smoke");
        encode_bytes_field(&mut graph, 5, &w_init);
        encode_bytes_field(&mut graph, 5, &b_init);
        encode_bytes_field(&mut graph, 11, &x_vi);
        encode_bytes_field(&mut graph, 12, &y_vi);

        let mut opset = Vec::new();
        encode_bytes_field(&mut opset, 1, b"");
        encode_varint_field(&mut opset, 2, 17);

        let mut model = Vec::new();
        encode_varint_field(&mut model, 1, 8); // ir_version = 8
        encode_bytes_field(&mut model, 8, &opset);
        encode_bytes_field(&mut model, 7, &graph);
        model
    }

    #[test]
    fn ort_runtime_loads_real_onnx_graph_and_executes_exact_tensor_inference() -> DocIntelResult<()>
    {
        let runtime = OrtRuntime::discover()?;
        let profile = runtime.hardware_profile();
        assert!(profile.logical_cores >= 1);
        assert!(profile
            .available_providers
            .contains(&ExecutionProviderKind::Cpu));

        let dir = tempdir().map_err(|e| ai_err("TEST_TEMPDIR", format!("{e}")))?;
        let model_path = dir.path().join("affine.onnx");
        let onnx_bytes = build_affine_mul_add_onnx();
        fs::write(&model_path, &onnx_bytes)
            .map_err(|e| ai_err("TEST_WRITE_ONNX", format!("{e}")))?;

        let model_ref = VerifiedModelRef {
            model_id: "docintel-affine-smoke".to_string(),
            version: "1.0.0".to_string(),
            model_path,
            expected_sha256: None,
            model_tier: Some(ModelTierPref::Tiny),
        };

        // DirectML pref selects DirectML when both host + ORT binary support it, otherwise falls back cleanly to CPU.
        let session_id = runtime.load_session(&model_ref, ExecutionProviderPref::DirectML)?;
        let desc = runtime.session_descriptor(session_id)?;
        let expected_dml = cfg!(target_os = "windows")
            && profile.accelerators.directml_supported
            && runtime.provider_support().directml;
        if !expected_dml {
            assert_eq!(desc.active_provider, ExecutionProviderKind::Cpu);
        }
        assert_eq!(desc.inputs.len(), 1);
        assert_eq!(desc.inputs[0].name, "X");
        assert_eq!(desc.inputs[0].element_type, Some(TensorDataType::Float32));
        assert_eq!(desc.outputs.len(), 1);
        assert_eq!(desc.outputs[0].name, "Y");

        // Y = X * [2.0, -3.0] + [1.5, 4.0] => [3.5 * 2 + 1.5, -1.5 * (-3) + 4] = [8.5, 8.5]
        let mut inputs = TensorMap::new();
        inputs.insert(
            "X".to_string(),
            TensorValue::from_f32(&[1, 2], vec![3.5, -1.5])?,
        );
        let cancel = CancelToken::new();
        let outputs = runtime.run(session_id, inputs, &cancel)?;
        let out_arr = outputs
            .get("Y")
            .and_then(TensorValue::as_f32)
            .ok_or_else(|| ai_err("TEST_OUTPUT_MISSING", "missing f32 output Y".to_string()))?;

        assert_eq!(out_arr.shape(), &[1, 2]);
        let vals: Vec<f32> = out_arr.iter().copied().collect();
        assert!((vals[0] - 8.5).abs() < 1e-5, "got {}", vals[0]);
        assert!((vals[1] - 8.5).abs() < 1e-5, "got {}", vals[1]);

        runtime.unload_session(session_id)?;
        assert_eq!(runtime.active_session_count(), 0);
        Ok(())
    }

    #[test]
    fn ort_runtime_rejects_corrupt_models_bad_inputs_and_cancellation() -> DocIntelResult<()> {
        let runtime = OrtRuntime::discover()?;
        let dir = tempdir().map_err(|e| ai_err("TEST_TEMPDIR", format!("{e}")))?;

        // Missing model.
        let missing = VerifiedModelRef {
            model_id: "missing-model".to_string(),
            version: "1.0.0".to_string(),
            model_path: dir.path().join("does_not_exist.onnx"),
            expected_sha256: None,
            model_tier: None,
        };
        assert!(runtime
            .load_session(&missing, ExecutionProviderPref::CpuOnly)
            .is_err());

        // Corrupt non-protobuf payload.
        let corrupt_path = dir.path().join("corrupt.onnx");
        fs::write(&corrupt_path, b"NOT_AN_ONNX_PROTOBUF_MODEL")
            .map_err(|e| ai_err("TEST_WRITE", format!("{e}")))?;
        let corrupt = VerifiedModelRef {
            model_id: "corrupt-model".to_string(),
            version: "1.0.0".to_string(),
            model_path: corrupt_path,
            expected_sha256: None,
            model_tier: None,
        };
        assert!(runtime
            .load_session(&corrupt, ExecutionProviderPref::CpuOnly)
            .is_err());

        // Oversized model guard before load.
        let valid_path = dir.path().join("valid.onnx");
        fs::write(&valid_path, build_affine_mul_add_onnx())
            .map_err(|e| ai_err("TEST_WRITE", format!("{e}")))?;
        let valid = VerifiedModelRef {
            model_id: "valid-model".to_string(),
            version: "1.0.0".to_string(),
            model_path: valid_path,
            expected_sha256: None,
            model_tier: None,
        };
        let tight_opts = OrtSessionOptions {
            max_model_bytes: 16,
            ..OrtSessionOptions::default()
        };
        assert!(runtime
            .load_session_with_options(&valid, ExecutionProviderPref::CpuOnly, &tight_opts)
            .is_err());

        // Valid load + unknown tensor name + cancelled run.
        let sid = runtime.load_session(&valid, ExecutionProviderPref::Auto)?;
        let mut wrong_name = TensorMap::new();
        wrong_name.insert(
            "NOPE".to_string(),
            TensorValue::from_f32(&[1, 2], vec![1.0, 2.0])?,
        );
        let cancel = CancelToken::new();
        assert!(runtime.run(sid, wrong_name, &cancel).is_err());

        cancel.cancel();
        let mut valid_inputs = TensorMap::new();
        valid_inputs.insert(
            "X".to_string(),
            TensorValue::from_f32(&[1, 2], vec![1.0, 2.0])?,
        );
        assert!(runtime.run(sid, valid_inputs, &cancel).is_err());

        runtime.unload_session(sid)?;
        assert!(runtime.unload_session(sid).is_err());
        Ok(())
    }

    #[test]
    fn ort_runtime_enforces_session_residency_cap_and_missing_dylib_error() -> DocIntelResult<()> {
        let missing_lib = OrtRuntime::from_library_path(
            Path::new("nonexistent_onnxruntime.dll"),
            OrtSessionOptions::default(),
        );
        assert!(missing_lib.is_err());

        let runtime = OrtRuntime::discover()?;
        let dir = tempdir().map_err(|e| ai_err("TEST_TEMPDIR", format!("{e}")))?;
        let valid_path = dir.path().join("cap_test.onnx");
        fs::write(&valid_path, build_affine_mul_add_onnx())
            .map_err(|e| ai_err("TEST_WRITE", format!("{e}")))?;

        let model = VerifiedModelRef {
            model_id: "cap-model".to_string(),
            version: "1.0.0".to_string(),
            model_path: valid_path,
            expected_sha256: None,
            model_tier: Some(ModelTierPref::Tiny),
        };
        let cap_one = OrtSessionOptions {
            max_loaded_sessions: 1,
            ..OrtSessionOptions::default()
        };

        let s1 =
            runtime.load_session_with_options(&model, ExecutionProviderPref::CpuOnly, &cap_one)?;
        let rejected =
            runtime.load_session_with_options(&model, ExecutionProviderPref::CpuOnly, &cap_one);
        assert!(rejected.is_err());

        runtime.unload_session(s1)?;
        let s2 =
            runtime.load_session_with_options(&model, ExecutionProviderPref::CpuOnly, &cap_one)?;
        runtime.unload_session(s2)?;
        assert_eq!(runtime.active_session_count(), 0);
        Ok(())
    }

    #[test]
    fn ort_runtime_routes_all_ep_preferences_verifies_parity_and_executes_fallback(
    ) -> DocIntelResult<()> {
        let runtime = OrtRuntime::discover()?;
        let support = runtime.provider_support();
        assert!(support.cpu, "CPU EP must always be reported available");

        let dir = tempdir().map_err(|e| ai_err("TEST_TEMPDIR", format!("{e}")))?;
        let model_path = dir.path().join("ep_parity.onnx");
        fs::write(&model_path, build_affine_mul_add_onnx())
            .map_err(|e| ai_err("TEST_WRITE_ONNX", format!("{e}")))?;

        let model = VerifiedModelRef {
            model_id: "docintel-ep-parity".to_string(),
            version: "1.0.0".to_string(),
            model_path,
            expected_sha256: None,
            model_tier: Some(ModelTierPref::Standard),
        };

        let mut ref_inputs = TensorMap::new();
        ref_inputs.insert(
            "X".to_string(),
            TensorValue::from_f32(&[1, 2], vec![3.5, -1.5])?,
        );
        let warmup = EpWarmupSpec::with_inputs(ref_inputs.clone())?;
        let cancel = CancelToken::new();

        for pref in [
            ExecutionProviderPref::CpuOnly,
            ExecutionProviderPref::Auto,
            ExecutionProviderPref::DirectML,
            ExecutionProviderPref::CoreML,
            ExecutionProviderPref::Xnnpack,
        ] {
            let outcome = runtime.load_session_with_ep_outcome(
                &model,
                pref,
                &OrtSessionOptions::default(),
                Some(&warmup),
                &cancel,
            )?;

            // Verify every selected EP matches CPU within parity tolerance via standalone check too.
            let parity =
                runtime.verify_session_parity(outcome.session_id, &model, &warmup, &cancel)?;
            assert!(
                parity.parity_passed,
                "parity failed for {pref:?}: {parity:?}"
            );
            assert!(
                parity.max_abs_diff < 1e-4,
                "unexpected drift {} for {pref:?}",
                parity.max_abs_diff
            );

            let out = runtime.run(outcome.session_id, ref_inputs.clone(), &cancel)?;
            let arr = out
                .get("Y")
                .and_then(TensorValue::as_f32)
                .ok_or_else(|| ai_err("TEST_MISSING_Y", "missing Y"))?;
            let vals: Vec<f32> = arr.iter().copied().collect();
            assert!((vals[0] - 8.5).abs() < 1e-4);
            assert!((vals[1] - 8.5).abs() < 1e-4);

            runtime.unload_session(outcome.session_id)?;
        }

        // Strict mode (`auto_fallback_to_cpu = false`) must refuse unavailable non-CPU EP rather than silently switching.
        let unavailable_pref = if cfg!(not(any(target_os = "macos", target_os = "ios"))) {
            ExecutionProviderPref::CoreML
        } else {
            ExecutionProviderPref::DirectML
        };
        let strict_opts = OrtSessionOptions {
            auto_fallback_to_cpu: false,
            ..OrtSessionOptions::default()
        };
        assert!(runtime
            .load_session_with_ep_outcome(&model, unavailable_pref, &strict_opts, None, &cancel)
            .is_err());

        Ok(())
    }

    #[test]
    fn ort_runtime_auto_disables_broken_or_disabled_ep_and_recovers_on_cpu() -> DocIntelResult<()> {
        let runtime = OrtRuntime::discover()?;
        let dir = tempdir().map_err(|e| ai_err("TEST_TEMPDIR", format!("{e}")))?;
        let model_path = dir.path().join("ep_disabled.onnx");
        fs::write(&model_path, build_affine_mul_add_onnx())
            .map_err(|e| ai_err("TEST_WRITE_ONNX", format!("{e}")))?;

        let model = VerifiedModelRef {
            model_id: "docintel-ep-disable".to_string(),
            version: "1.0.0".to_string(),
            model_path,
            expected_sha256: None,
            model_tier: Some(ModelTierPref::Tiny),
        };

        runtime.set_provider_disabled(
            ExecutionProviderKind::DirectML,
            Some(EpFallbackReason::SlowerThanCpu {
                provider: ExecutionProviderKind::DirectML,
                ep_median_ns: 2_000_000,
                cpu_median_ns: 500_000,
            }),
        );
        runtime.set_provider_disabled(
            ExecutionProviderKind::Xnnpack,
            Some(EpFallbackReason::ParityMismatch {
                provider: ExecutionProviderKind::Xnnpack,
                max_abs_diff_milli: 25,
                detail: "synthetic parity mismatch test".to_string(),
            }),
        );

        assert_eq!(runtime.disabled_providers().len(), 2);

        let cancel = CancelToken::new();
        let outcome = runtime.load_session_with_ep_outcome(
            &model,
            ExecutionProviderPref::DirectML,
            &OrtSessionOptions::default(),
            None,
            &cancel,
        )?;
        assert_eq!(outcome.active_provider, ExecutionProviderKind::Cpu);
        assert!(outcome.fell_back_to_cpu);
        assert!(outcome.attempts.iter().any(|a| {
            matches!(
                a.reason,
                Some(EpFallbackReason::PreviouslyDisabled {
                    provider: ExecutionProviderKind::DirectML
                })
            )
        }));

        runtime.unload_session(outcome.session_id)?;
        runtime.reset_disabled_providers();
        assert!(runtime.disabled_providers().is_empty());

        // Direct commit against an unsupported EP on this host returns explicit registration Err (never silent CPU swap).
        let foreign_ep = if cfg!(target_os = "macos") || cfg!(target_os = "ios") {
            ExecutionProviderKind::DirectML
        } else {
            ExecutionProviderKind::CoreML
        };
        let err_commit = commit_session_for_ep(
            &runtime.env,
            &model.model_path,
            foreign_ep,
            &runtime.profile,
            1,
            &OrtSessionOptions::default(),
        );
        assert!(
            err_commit.is_err(),
            "foreign EP {foreign_ep:?} must error cleanly rather than silently succeeding"
        );
        Ok(())
    }

    #[test]
    fn ort_runtime_accounts_resident_rss_enforces_budget_and_selects_adaptive_models(
    ) -> DocIntelResult<()> {
        let runtime = OrtRuntime::discover()?;
        let dir = tempdir().map_err(|e| ai_err("TEST_TEMPDIR", format!("{e}")))?;
        let model_path = dir.path().join("rss_budget.onnx");
        fs::write(&model_path, build_affine_mul_add_onnx())
            .map_err(|e| ai_err("TEST_WRITE_ONNX", format!("{e}")))?;

        let model = VerifiedModelRef {
            model_id: "docintel-rss-check".to_string(),
            version: "1.0.0".to_string(),
            model_path,
            expected_sha256: None,
            model_tier: Some(ModelTierPref::Tiny),
        };

        assert_eq!(runtime.estimated_resident_model_rss_mb(), 0);
        // A single small model consumes 4 MiB floor estimate; budget 5 MiB admits 1 session and blocks the 2nd.
        let opts = OrtSessionOptions {
            max_loaded_sessions: 8,
            max_resident_model_rss_mb: 5,
            ..OrtSessionOptions::default()
        };
        let s1 =
            runtime.load_session_with_options(&model, ExecutionProviderPref::CpuOnly, &opts)?;
        assert_eq!(runtime.estimated_resident_model_rss_mb(), 4);

        let rejected =
            runtime.load_session_with_options(&model, ExecutionProviderPref::CpuOnly, &opts);
        assert!(matches!(
            rejected,
            Err(DocIntelError::ResourceLimitExceeded {
                ref limit_name,
                ..
            }) if limit_name == "max_onnx_resident_rss_mb"
        ));

        let candidates = vec![
            ModelFootprintSpec::new("ocr-tiny", ModelTierPref::Tiny, 8 * 1024 * 1024, 24),
            ModelFootprintSpec::new(
                "ocr-standard",
                ModelTierPref::Standard,
                80 * 1024 * 1024,
                240,
            ),
            ModelFootprintSpec::new(
                "ocr-accurate",
                ModelTierPref::Accurate,
                240 * 1024 * 1024,
                700,
            ),
        ];
        let decision =
            runtime.select_adaptive_model(&candidates, &AdaptiveModelPolicy::default())?;
        assert!(decision.estimated_total_rss_mb <= runtime.hardware_profile().peak_rss_budget_mb);
        assert!(matches!(
            runtime.select_adaptive_tier(&AdaptiveModelPolicy::default()),
            ModelTierPref::Tiny | ModelTierPref::Standard | ModelTierPref::Accurate
        ));

        runtime.unload_session(s1)?;
        assert_eq!(runtime.estimated_resident_model_rss_mb(), 0);
        Ok(())
    }

    #[test]
    fn ort_runtime_optimizes_graph_and_generates_pruning_manifest_with_zero_drift(
    ) -> DocIntelResult<()> {
        let runtime = OrtRuntime::discover()?;
        let dir = tempdir().map_err(|e| ai_err("TEST_TEMPDIR", format!("{e}")))?;
        let raw_path = dir.path().join("redundant_affine.onnx");
        let opt_path = dir.path().join("redundant_affine.opt.onnx");
        let cfg_path = dir.path().join("required_operators.config");

        // Graph with redundant Identity nodes that ONNX Runtime Level3 cleanly eliminates:
        // X -> Identity -> Mul(W) -> Add(B) -> Identity -> Y
        let id_in = encode_node(&["X"], &["X_id"], "Identity");
        let mul_node = encode_node(&["X_id", "W"], &["T"], "Mul");
        let add_node = encode_node(&["T", "B"], &["T_add"], "Add");
        let id_out = encode_node(&["T_add"], &["Y"], "Identity");
        let w_init = encode_f32_tensor_proto("W", &[1, 2], &[2.0, -3.0]);
        let b_init = encode_f32_tensor_proto("B", &[1, 2], &[1.5, 4.0]);
        let x_vi = encode_value_info_f32("X", &[1, 2]);
        let y_vi = encode_value_info_f32("Y", &[1, 2]);

        let mut graph = Vec::new();
        encode_bytes_field(&mut graph, 1, &id_in);
        encode_bytes_field(&mut graph, 1, &mul_node);
        encode_bytes_field(&mut graph, 1, &add_node);
        encode_bytes_field(&mut graph, 1, &id_out);
        encode_bytes_field(&mut graph, 2, b"docintel_redundant_affine");
        encode_bytes_field(&mut graph, 5, &w_init);
        encode_bytes_field(&mut graph, 5, &b_init);
        encode_bytes_field(&mut graph, 11, &x_vi);
        encode_bytes_field(&mut graph, 12, &y_vi);

        let mut opset = Vec::new();
        encode_bytes_field(&mut opset, 1, b"");
        encode_varint_field(&mut opset, 2, 17);

        let mut model_bytes = Vec::new();
        encode_varint_field(&mut model_bytes, 1, 8);
        encode_bytes_field(&mut model_bytes, 8, &opset);
        encode_bytes_field(&mut model_bytes, 7, &graph);

        fs::write(&raw_path, model_bytes).map_err(|e| ai_err("TEST_WRITE_ONNX", format!("{e}")))?;

        let report =
            runtime.optimize_model_graph(&raw_path, &opt_path, &OrtSessionOptions::default())?;
        assert_eq!(report.baseline_nodes, 4);
        assert!(report.optimized_nodes < report.baseline_nodes);
        assert!(report.nodes_eliminated >= 1);

        let raw_ref = VerifiedModelRef {
            model_id: "redundant-raw".to_owned(),
            version: "1.0.0".to_owned(),
            model_path: raw_path.clone(),
            expected_sha256: None,
            model_tier: Some(ModelTierPref::Tiny),
        };
        let opt_ref = VerifiedModelRef {
            model_id: "redundant-opt".to_owned(),
            version: "1.0.0".to_owned(),
            model_path: opt_path.clone(),
            expected_sha256: None,
            model_tier: Some(ModelTierPref::Tiny),
        };

        let s_raw = runtime.load_session(&raw_ref, ExecutionProviderPref::CpuOnly)?;
        let s_opt = runtime.load_session(&opt_ref, ExecutionProviderPref::CpuOnly)?;
        let mut inputs = TensorMap::new();
        inputs.insert(
            "X".to_owned(),
            TensorValue::from_f32(&[1, 2], vec![3.5, -2.0])?,
        );
        let cancel = CancelToken::new();
        let out_raw = runtime.run(s_raw, inputs.clone(), &cancel)?;
        let out_opt = runtime.run(s_opt, inputs.clone(), &cancel)?;
        let (matched_opt, diff_raw_opt, _, ref_notes) =
            crate::ep::compare_tensor_maps(&out_raw, &out_opt, 1e-6)?;
        assert!(
            matched_opt && diff_raw_opt <= 1e-6,
            "Level3 drifted by {diff_raw_opt}: {ref_notes:?}"
        );
        // Free CPU sessions before loading EP session so Tier A (max 2 sessions) stays within cap.
        runtime.unload_session(s_raw)?;
        runtime.unload_session(s_opt)?;

        // Verify accelerated EP routing (DirectML on Windows / Xnnpack / CoreML when compiled)
        // preserves exact numerical output relative to CPU.
        let mut ep_inputs = TensorMap::new();
        ep_inputs.insert(
            "X".to_owned(),
            TensorValue::from_f32(&[1, 2], vec![3.5, -2.0])?,
        );
        let outcome = runtime.load_session_with_ep_outcome(
            &opt_ref,
            ExecutionProviderPref::Auto,
            &OrtSessionOptions::default(),
            Some(&EpWarmupSpec {
                reference_inputs: ep_inputs,
                warmup_runs: 1,
                bench_runs: 3,
                max_abs_diff_f32: 1e-4,
                max_slowdown_ratio: 100.0,
            }),
            &cancel,
        )?;
        let out_auto = runtime.run(outcome.session_id, inputs, &cancel)?;
        let (matched_ep, diff_ep_cpu, _, ep_notes) =
            crate::ep::compare_tensor_maps(&out_raw, &out_auto, 1e-4)?;
        assert!(
            matched_ep && diff_ep_cpu <= 1e-4,
            "EP drifted by {diff_ep_cpu}: {ep_notes:?}"
        );

        let pruning_report = crate::pruning::export_ort_pruning_config(
            &[&raw_path, &opt_path],
            8 * 1024 * 1024,
            Some(&cfg_path),
        )?;
        assert!(cfg_path.is_file());
        assert!(pruning_report.kept_operator_count <= 3);
        assert!(pruning_report.operator_reduction_pct > 95.0);

        runtime.unload_session(outcome.session_id)?;
        Ok(())
    }

    #[test]
    fn locate_library_resolves_macos_and_ios_frameworks_bundles(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mac_exe_dir = dir
            .path()
            .join("docintel_app.app")
            .join("Contents")
            .join("MacOS");
        let mac_fw_dir = dir
            .path()
            .join("docintel_app.app")
            .join("Contents")
            .join("Frameworks");
        std::fs::create_dir_all(&mac_exe_dir)?;
        std::fs::create_dir_all(&mac_fw_dir)?;
        let mac_ort = mac_fw_dir.join("libonnxruntime.dylib");
        std::fs::write(&mac_ort, b"macho-ort-stub")?;

        let found_mac = collect_ort_library_candidates(
            None,
            &[],
            Some(&mac_exe_dir),
            "libonnxruntime.dylib",
            "macos-universal",
        )
        .into_iter()
        .find(|p| p.is_file());
        assert_eq!(
            found_mac.as_deref().and_then(|p| p.canonicalize().ok()),
            mac_ort.canonicalize().ok()
        );

        let ios_exe_dir = dir.path().join("Runner.app");
        let ios_ort_bin = ios_exe_dir
            .join("Frameworks")
            .join("onnxruntime.framework")
            .join("onnxruntime");
        let ios_ort_parent = ios_ort_bin
            .parent()
            .ok_or("missing ios ort framework parent dir")?;
        std::fs::create_dir_all(ios_ort_parent)?;
        std::fs::write(&ios_ort_bin, b"ios-ort-stub")?;

        let found_ios = collect_ort_library_candidates(
            None,
            &[],
            Some(&ios_exe_dir),
            "libonnxruntime.dylib",
            "ios-arm64",
        )
        .into_iter()
        .find(|p| p.is_file());
        assert_eq!(found_ios.as_deref(), Some(ios_ort_bin.as_path()));
        Ok(())
    }

    #[test]
    fn ort_runtime_runs_1s_ep_micro_benchmark_and_reports_latency_parity() -> DocIntelResult<()> {
        let runtime = OrtRuntime::discover()?;
        let cancel = CancelToken::new();
        let report = runtime.run_ep_micro_benchmark(ExecutionProviderPref::Auto, None, &cancel)?;

        assert_eq!(report.requested_ep, ExecutionProviderPref::Auto);
        assert!(report.cpu_median_ns > 0);
        assert!(report.cpu_median_us >= 1);
        assert!(report.warmup_runs >= 2);
        assert!(report.bench_runs >= 10);
        assert!(
            report.total_elapsed_ms < 2500.0,
            "micro-benchmark took {:.1} ms",
            report.total_elapsed_ms
        );
        assert_eq!(report.candidates.len(), 4);

        let cpu = report
            .candidates
            .iter()
            .find(|c| c.provider == ExecutionProviderKind::Cpu);
        assert!(cpu.is_some());
        if let Some(cpu_entry) = cpu {
            assert!(cpu_entry.available_on_host);
            assert!(cpu_entry.executed);
            assert!(cpu_entry.parity_passed);
            assert!((cpu_entry.speedup_vs_cpu - 1.0).abs() < 1e-4);
        }

        let selected_count = report.candidates.iter().filter(|c| c.selected).count();
        assert_eq!(selected_count, 1);
        assert!(report
            .candidates
            .iter()
            .any(|c| c.provider == report.best_ep && c.selected && c.parity_passed));

        let probe = OrtRuntime::locate_library_diagnostics(None);
        assert!(probe.found_path.is_some());
        assert!(!probe.searched_locations.is_empty());
        if cfg!(target_os = "windows") {
            assert!(probe.sidecar_present);
        }
        assert_eq!(runtime.cached_best_ep(), Some(report.best_ep));

        let (throttled_ep, throttled_tier, throttled_threads) = runtime
            .recommend_adaptive_ep_and_tier(
                ExecutionProviderPref::Auto,
                true,
                None,
                &AdaptiveModelPolicy::default(),
            );
        assert_eq!(throttled_ep, ExecutionProviderPref::CpuOnly);
        assert_eq!(throttled_tier, ModelTierPref::Tiny);
        assert_eq!(throttled_threads, 1);

        let (nominal_ep, _, nominal_threads) = runtime.recommend_adaptive_ep_and_tier(
            ExecutionProviderPref::Auto,
            false,
            Some(32),
            &AdaptiveModelPolicy::default(),
        );
        assert!((1..=4).contains(&nominal_threads));
        assert!(matches!(
            nominal_ep,
            ExecutionProviderPref::Auto
                | ExecutionProviderPref::DirectML
                | ExecutionProviderPref::CoreML
                | ExecutionProviderPref::Xnnpack
        ));
        Ok(())
    }

    #[test]
    fn ort_session_pool_runs_concurrently_with_bounded_replicas_and_rss_cap() -> DocIntelResult<()>
    {
        let runtime = Arc::new(OrtRuntime::discover()?);
        let cancel = CancelToken::new();
        let onnx_bytes = build_ep_micro_probe_onnx(64, 128, 128);
        let probe_file = TempProbeOnnxFile::write_unique(&onnx_bytes)?;
        let model = VerifiedModelRef {
            model_id: "pool-probe-811".to_string(),
            version: "1.0.0".to_string(),
            model_path: probe_file.path().to_path_buf(),
            expected_sha256: None,
            model_tier: Some(ModelTierPref::Tiny),
        };

        let opts = OrtSessionOptions {
            max_pool_replicas: 3,
            max_resident_model_rss_mb: 256,
            ..OrtSessionOptions::default()
        };
        let sid =
            runtime.load_session_with_options(&model, ExecutionProviderPref::CpuOnly, &opts)?;
        let prewarmed = runtime.prewarm_session_replicas(sid, 3, &cancel)?;
        assert_eq!(prewarmed, 3);

        let x_vals: Vec<f32> = (0..(64 * 128))
            .map(|idx| ((idx % 19) as f32) * 0.05)
            .collect();
        let template_input = TensorValue::from_f32(&[64, 128], x_vals)?;

        std::thread::scope(|s| -> DocIntelResult<()> {
            let mut handles = Vec::new();
            for _ in 0..3 {
                let rt = Arc::clone(&runtime);
                let c = &cancel;
                let inp = template_input.clone();
                handles.push(s.spawn(move || -> DocIntelResult<()> {
                    for _ in 0..4 {
                        let mut map = TensorMap::new();
                        map.insert("X".to_string(), inp.clone());
                        let out = rt.run(sid, map, c)?;
                        assert!(!out.is_empty());
                    }
                    Ok(())
                }));
            }
            for h in handles {
                h.join()
                    .map_err(|_| ai_err("POOL_TEST_JOIN", "concurrent pool worker panicked"))??;
            }
            Ok(())
        })?;

        let stats = runtime.session_pool_stats(sid)?;
        assert_eq!(stats.max_replicas, 3);
        assert_eq!(stats.active_replicas, 3);
        assert!(stats.pool_hits >= 12);
        assert_eq!(stats.in_flight, 0);
        assert!(stats.estimated_total_rss_mb <= 256);

        // GPU EPs default to 1 pooled replica unless explicitly requested to avoid VRAM duplication.
        assert_eq!(
            resolve_session_pool_cap(
                ExecutionProviderKind::DirectML,
                0,
                DeviceTier::HighSpecDesktop,
                16,
                16,
                1024
            ),
            1
        );
        assert_eq!(
            resolve_session_pool_cap(
                ExecutionProviderKind::Cpu,
                6,
                DeviceTier::LowResourceMobile,
                4,
                32,
                64
            ),
            2
        );

        runtime.unload_session(sid)?;
        assert_eq!(runtime.estimated_resident_model_rss_mb(), 0);
        Ok(())
    }
}

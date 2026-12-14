//! Dynamic-loaded ONNX Runtime (`ort`) wrapper implementing [`InferenceRuntime`] (`REQ-AI-001`, `ADR-006`).
//!
//! Enforces zero-network dynamic library discovery, telemetry opt-out (`with_telemetry(false)`),
//! `catch_unwind` FFI guards, pre-flight `.onnx` file caps, and deterministic CPU fallback.

use std::collections::HashMap;
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use docintel_types::{CancelToken, DeviceTier, DocIntelError, DocIntelResult};
use ort::environment::Environment;
use ort::ep::CPU;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::{Session, SessionInputValue};
use ort::value::{Outlet, TensorElementType, TensorRef, ValueType};

use crate::types::{
    ExecutionProviderKind, ExecutionProviderPref, HardwareProfile, OrtSessionOptions,
    SessionDescriptor, SessionId, TensorDataType, TensorMap, TensorSpec, TensorValue,
    VerifiedModelRef,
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
}

struct ActiveSession {
    model_id: String,
    active_provider: ExecutionProviderKind,
    input_specs: Vec<TensorSpec>,
    output_specs: Vec<TensorSpec>,
    session: Session,
}

/// Panic-isolated, zero-network ONNX Runtime session manager backed by dynamically loaded `ort`.
pub struct OrtRuntime {
    env: Environment,
    profile: HardwareProfile,
    default_options: OrtSessionOptions,
    sessions: Mutex<HashMap<SessionId, Arc<Mutex<ActiveSession>>>>,
    next_id: AtomicU64,
    library_path: PathBuf,
}

impl OrtRuntime {
    /// Locates the platform ONNX Runtime shared library (`onnxruntime.dll` / `libonnxruntime.so` / `libonnxruntime.dylib`).
    pub fn locate_library(explicit_dir: Option<&Path>) -> Option<PathBuf> {
        let lib_name = platform_ort_library_name();
        let mut candidates: Vec<PathBuf> = Vec::new();

        if let Some(dir) = explicit_dir {
            candidates.push(dir.join(lib_name));
        }

        for env_key in ["DOCINTEL_ORT_PATH", "ORT_DYLIB_PATH"] {
            if let Ok(env_val) = std::env::var(env_key) {
                let trimmed = env_val.trim();
                if !trimmed.is_empty() {
                    let p = PathBuf::from(trimmed);
                    if p.is_file() {
                        candidates.push(p);
                    } else {
                        candidates.push(p.join(lib_name));
                    }
                }
            }
        }

        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(exe_dir) = exe_path.parent() {
                candidates.push(exe_dir.join(lib_name));
                candidates.push(exe_dir.join("lib").join(lib_name));
            }
        }

        let platform_subdir = platform_native_subdir();
        for prefix in [
            Path::new("."),
            Path::new(".."),
            Path::new("../.."),
            Path::new("../../.."),
        ] {
            candidates.push(prefix.join(lib_name));
            candidates.push(
                prefix
                    .join("native_libs")
                    .join(platform_subdir)
                    .join(lib_name),
            );
        }

        candidates.into_iter().find(|p| p.is_file())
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
        let logical_cores = std::thread::available_parallelism()
            .map(|n| u32::try_from(n.get()).unwrap_or(4))
            .unwrap_or(2);
        let tier = if logical_cores <= 4 {
            DeviceTier::LowResourceMobile
        } else if logical_cores <= 8 {
            DeviceTier::StandardMobileOrLaptop
        } else {
            DeviceTier::HighSpecDesktop
        };

        Ok(Self {
            env,
            profile: HardwareProfile {
                device_tier: tier,
                logical_cores,
                available_providers: vec![ExecutionProviderKind::Cpu],
            },
            default_options,
            sessions: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            library_path: library_path.to_path_buf(),
        })
    }

    /// Returns the filesystem path of the bound ONNX Runtime shared library.
    pub fn library_path(&self) -> &Path {
        &self.library_path
    }

    /// Loads an ONNX model with explicit [`OrtSessionOptions`] overrides.
    pub fn load_session_with_options(
        &self,
        model: &VerifiedModelRef,
        ep_pref: ExecutionProviderPref,
        options: &OrtSessionOptions,
    ) -> DocIntelResult<SessionId> {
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
            match self.profile.device_tier {
                DeviceTier::LowResourceMobile => 2,
                DeviceTier::StandardMobileOrLaptop => 6,
                DeviceTier::HighSpecDesktop => 16,
            }
        } else {
            options.max_loaded_sessions
        };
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
        }

        let intra_threads = if options.intra_threads == 0 {
            self.profile
                .device_tier
                .max_page_workers(self.profile.logical_cores) as usize
        } else {
            options.intra_threads
        };

        // Always configure deterministic CPU fallback; hardware EPs register cleanly in 6.3.1.
        let active_provider = match ep_pref {
            ExecutionProviderPref::Auto
            | ExecutionProviderPref::CpuOnly
            | ExecutionProviderPref::DirectML
            | ExecutionProviderPref::CoreML
            | ExecutionProviderPref::Xnnpack => ExecutionProviderKind::Cpu,
        };

        let model_path = model.model_path.clone();
        let opt_level = if options.enable_graph_optimizations {
            GraphOptimizationLevel::Level3
        } else {
            GraphOptimizationLevel::Disable
        };

        let session = panic::catch_unwind(AssertUnwindSafe(|| -> DocIntelResult<Session> {
            let mut builder = Session::builder(&self.env)
                .map_err(|e| ai_err("ORT_SESSION_BUILDER", e.to_string()))?
                .with_optimization_level(opt_level)
                .map_err(|e| ai_err("ORT_OPT_LEVEL", e.to_string()))?
                .with_intra_threads(intra_threads.max(1))
                .map_err(|e| ai_err("ORT_INTRA_THREADS", e.to_string()))?
                .with_inter_threads(options.inter_threads.max(1))
                .map_err(|e| ai_err("ORT_INTER_THREADS", e.to_string()))?
                .with_execution_providers([CPU::default().build()])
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
        })??;

        let input_specs: Vec<TensorSpec> = session.inputs().iter().map(outlet_to_spec).collect();
        let output_specs: Vec<TensorSpec> = session.outputs().iter().map(outlet_to_spec).collect();

        let session_id = SessionId(self.next_id.fetch_add(1, Ordering::AcqRel));
        let active = Arc::new(Mutex::new(ActiveSession {
            model_id: model.model_id.clone(),
            active_provider,
            input_specs,
            output_specs,
            session,
        }));

        let mut guard = self
            .sessions
            .lock()
            .map_err(|_| ai_err("SESSION_LOCK_POISONED", "AI session registry lock poisoned"))?;
        guard.insert(session_id, active);
        Ok(session_id)
    }

    /// Returns metadata descriptors (inputs, outputs, active EP) for a loaded session.
    pub fn session_descriptor(&self, session_id: SessionId) -> DocIntelResult<SessionDescriptor> {
        let session_arc = self.get_session_arc(session_id)?;
        let active = session_arc
            .lock()
            .map_err(|_| ai_err("SESSION_LOCK_POISONED", "session mutex poisoned"))?;
        Ok(SessionDescriptor {
            session_id,
            model_id: active.model_id.clone(),
            active_provider: active.active_provider,
            inputs: active.input_specs.clone(),
            outputs: active.output_specs.clone(),
        })
    }

    /// Returns count of currently resident ONNX sessions.
    pub fn active_session_count(&self) -> usize {
        self.sessions.lock().map(|g| g.len()).unwrap_or(0)
    }

    fn get_session_arc(&self, session_id: SessionId) -> DocIntelResult<Arc<Mutex<ActiveSession>>> {
        let guard = self
            .sessions
            .lock()
            .map_err(|_| ai_err("SESSION_LOCK_POISONED", "AI session registry lock poisoned"))?;
        guard.get(&session_id).cloned().ok_or_else(|| {
            ai_err(
                "SESSION_NOT_FOUND",
                format!("unknown session id {}", session_id.0),
            )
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

        let session_arc = self.get_session_arc(session_id)?;
        let mut active = session_arc
            .lock()
            .map_err(|_| ai_err("SESSION_LOCK_POISONED", "session mutex poisoned"))?;

        for name in inputs.keys() {
            if !active.input_specs.iter().any(|s| s.name == *name) {
                return Err(DocIntelError::invalid_input(
                    "UNKNOWN_INPUT_TENSOR",
                    format!("model does not declare input tensor '{name}'"),
                ));
            }
        }

        let output_specs = active.output_specs.clone();
        let ort_inputs = build_ort_inputs(&inputs)?;

        cancel.check("ort_before_session_run")?;
        let outputs_map = panic::catch_unwind(AssertUnwindSafe(|| -> DocIntelResult<TensorMap> {
            let outputs = active
                .session
                .run(ort_inputs)
                .map_err(|e| ai_err("ORT_RUN_FAILED", e.to_string()))?;

            let mut result = TensorMap::new();
            for spec in &output_specs {
                let dyn_val = &outputs[spec.name.as_str()];
                let extracted = extract_tensor_value(dyn_val, spec.element_type)?;
                result.insert(spec.name.clone(), extracted);
            }
            Ok(result)
        }))
        .map_err(|_| ai_err("ORT_RUN_PANIC", "ONNX Runtime panicked during inference"))??;

        cancel.check("ort_run_complete")?;
        Ok(outputs_map)
    }

    fn unload_session(&self, session_id: SessionId) -> DocIntelResult<()> {
        let mut guard = self
            .sessions
            .lock()
            .map_err(|_| ai_err("SESSION_LOCK_POISONED", "AI session registry lock poisoned"))?;
        if guard.remove(&session_id).is_none() {
            return Err(ai_err(
                "SESSION_NOT_FOUND",
                format!("unknown session id {}", session_id.0),
            ));
        }
        Ok(())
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

fn build_ort_inputs(inputs: &TensorMap) -> DocIntelResult<Vec<(String, SessionInputValue<'_>)>> {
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
    let inferred = match dyn_val.dtype() {
        ValueType::Tensor { ty, .. } => map_ort_element_type(*ty),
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
    #[cfg(target_os = "android")]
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

    // Minimal deterministic ONNX Protobuf encoder generating a genuine opset-17 `Mul -> Add`
    // affine graph (`Y = X * [2.0, -3.0] + [1.5, 4.0]`) without Python or external blobs.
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
        // data_type = 1 (FLOAT)
        encode_varint_field(&mut msg, 2, 1);
        // float_data packed? Protobuf v3 allows repeated scalar field 4 or raw_data field 9.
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

        // DirectML pref falls back deterministically to CPU when hardware EP is absent.
        let session_id = runtime.load_session(&model_ref, ExecutionProviderPref::DirectML)?;
        let desc = runtime.session_descriptor(session_id)?;
        assert_eq!(desc.active_provider, ExecutionProviderKind::Cpu);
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
}

//! Core data contracts for local ONNX Runtime (`ort`) sessions, execution providers,
//! and typed multi-dimensional inference tensors (`REQ-AI-001`, `ADR-006`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use docintel_types::{DeviceTier, DocIntelError, DocIntelResult};
use ndarray::{ArrayD, IxDyn};
use serde::{Deserialize, Serialize};

use crate::hardware::{AcceleratorCapabilities, CpuCapabilities, MemoryCapabilities};

/// Opaque session identifier issued by [`crate::InferenceRuntime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionId(pub u64);

/// Preferred hardware execution provider order passed when loading an ONNX session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExecutionProviderPref {
    /// Automatically choose the best available hardware provider, falling back cleanly to CPU.
    #[default]
    Auto,
    /// Force deterministic CPU execution.
    CpuOnly,
    /// Request Windows DirectML GPU/NPU acceleration with automatic CPU fallback.
    DirectML,
    /// Request Apple CoreML ANE/GPU acceleration with automatic CPU fallback.
    CoreML,
    /// Request mobile ARM/x86 XNNPACK acceleration with automatic CPU fallback.
    Xnnpack,
}

/// Concrete execution provider active for a loaded session or detected by the probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExecutionProviderKind {
    /// Deterministic ONNX Runtime CPU execution provider.
    Cpu,
    /// Windows DirectML execution provider.
    DirectML,
    /// Apple CoreML execution provider.
    CoreML,
    /// XNNPACK SIMD execution provider.
    Xnnpack,
}

/// Hardware profile detected at runtime (`REQ-AI-002`, `0.2.4`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareProfile {
    /// Classified device capability tier.
    pub device_tier: DeviceTier,
    /// Detected logical CPU threads.
    pub logical_cores: u32,
    /// Execution providers active/supported in priority order (`Cpu` always present).
    pub available_providers: Vec<ExecutionProviderKind>,
    /// Detailed CPU core & SIMD ISA flags.
    pub cpu: CpuCapabilities,
    /// Physical and available system memory reported by OS probe.
    pub memory: MemoryCapabilities,
    /// Detected GPU/NPU/EP acceleration hardware capabilities.
    pub accelerators: AcceleratorCapabilities,
    /// Adaptive default model tier recommended from RAM + core envelope.
    pub recommended_model_tier: ModelTierPref,
    /// Recommended bounded worker concurrency derived from `DeviceTier::max_page_workers`.
    pub recommended_workers: u32,
    /// Target peak RSS budget (`MiB`, `450 / 900 / 3072`).
    pub peak_rss_budget_mb: u32,
    /// Target tile cache budget (`MiB`, `96 / 256 / 512`).
    pub tile_cache_budget_mb: u32,
    /// Concise non-sensitive classification explanation.
    pub classification_reason: String,
}

/// Adaptive model quality tier requested by the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelTierPref {
    /// Small quantized INT8 weights suited for Tier A memory limits.
    Tiny,
    /// Balanced speed/accuracy weights for Tier B devices.
    Standard,
    /// High-accuracy weights for Tier C workstations.
    Accurate,
}

/// Reference to a verified local `.onnx` model file ready for session loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedModelRef {
    /// Stable logical model identifier (e.g., `"paddleocr-det-v4"`).
    pub model_id: String,
    /// Semantic version string (`"1.0.0"`).
    pub version: String,
    /// Local filesystem path to the `.onnx` graph file.
    pub model_path: PathBuf,
    /// Optional hex-encoded SHA-256 digest asserted by `docintel-models`.
    pub expected_sha256: Option<String>,
    /// Target model footprint tier.
    pub model_tier: Option<ModelTierPref>,
}

/// Element scalar type supported across our ONNX tensor boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TensorDataType {
    /// 32-bit IEEE floating point (`float32`).
    Float32,
    /// 64-bit signed integer (`int64`).
    Int64,
    /// 8-bit unsigned integer (`uint8`).
    Uint8,
}

/// Metadata descriptor for a single ONNX session input or output tensor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TensorSpec {
    /// Graph tensor name.
    pub name: String,
    /// Scalar element type (`None` for non-numeric or unsupported ONNX types).
    pub element_type: Option<TensorDataType>,
    /// Dimension extents (`None` marks symbolic/dynamic axes such as batch size `N`).
    pub shape_dims: Vec<Option<usize>>,
}

/// Active loaded ONNX session inspection summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDescriptor {
    /// Assigned runtime session ID.
    pub session_id: SessionId,
    /// Model identifier.
    pub model_id: String,
    /// Concrete execution provider selected for this session.
    pub active_provider: ExecutionProviderKind,
    /// Graph input tensor descriptors.
    pub inputs: Vec<TensorSpec>,
    /// Graph output tensor descriptors.
    pub outputs: Vec<TensorSpec>,
}

/// Typed CPU tensor container passed into and returned from [`crate::InferenceRuntime::run`].
#[derive(Debug, Clone, PartialEq)]
pub enum TensorValue {
    /// Contiguous or strided `f32` multi-dimensional array.
    Float32(ArrayD<f32>),
    /// Contiguous or strided `i64` multi-dimensional array.
    Int64(ArrayD<i64>),
    /// Contiguous or strided `u8` multi-dimensional array.
    Uint8(ArrayD<u8>),
}

impl TensorValue {
    /// Builds a [`TensorValue::Float32`] from shape dims and flat row-major data.
    pub fn from_f32(shape: &[usize], data: Vec<f32>) -> DocIntelResult<Self> {
        ArrayD::from_shape_vec(IxDyn(shape), data)
            .map(Self::Float32)
            .map_err(|err| {
                DocIntelError::invalid_input(
                    "INVALID_TENSOR_SHAPE",
                    format!("f32 tensor shape mismatch: {err}"),
                )
            })
    }

    /// Builds a [`TensorValue::Int64`] from shape dims and flat row-major data.
    pub fn from_i64(shape: &[usize], data: Vec<i64>) -> DocIntelResult<Self> {
        ArrayD::from_shape_vec(IxDyn(shape), data)
            .map(Self::Int64)
            .map_err(|err| {
                DocIntelError::invalid_input(
                    "INVALID_TENSOR_SHAPE",
                    format!("i64 tensor shape mismatch: {err}"),
                )
            })
    }

    /// Builds a [`TensorValue::Uint8`] from shape dims and flat row-major data.
    pub fn from_u8(shape: &[usize], data: Vec<u8>) -> DocIntelResult<Self> {
        ArrayD::from_shape_vec(IxDyn(shape), data)
            .map(Self::Uint8)
            .map_err(|err| {
                DocIntelError::invalid_input(
                    "INVALID_TENSOR_SHAPE",
                    format!("u8 tensor shape mismatch: {err}"),
                )
            })
    }

    /// Returns the tensor dimension extents.
    pub fn shape(&self) -> &[usize] {
        match self {
            Self::Float32(a) => a.shape(),
            Self::Int64(a) => a.shape(),
            Self::Uint8(a) => a.shape(),
        }
    }

    /// Returns a slice view if this tensor stores `f32` elements and is standard-layout contiguous.
    pub fn as_f32(&self) -> Option<&ArrayD<f32>> {
        match self {
            Self::Float32(a) => Some(a),
            _ => None,
        }
    }

    /// Returns a view if this tensor stores `i64` elements.
    pub fn as_i64(&self) -> Option<&ArrayD<i64>> {
        match self {
            Self::Int64(a) => Some(a),
            _ => None,
        }
    }

    /// Returns a view if this tensor stores `u8` elements.
    pub fn as_u8(&self) -> Option<&ArrayD<u8>> {
        match self {
            Self::Uint8(a) => Some(a),
            _ => None,
        }
    }
}

/// Deterministic ordered map of tensor names to typed tensor payloads.
pub type TensorMap = BTreeMap<String, TensorValue>;

/// Session creation & safety options for [`crate::OrtRuntime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrtSessionOptions {
    /// Number of intra-op execution threads (`0` = derived from `DeviceTier`).
    pub intra_threads: usize,
    /// Number of inter-op parallel operator threads (`1` default sequential).
    pub inter_threads: usize,
    /// Hard upper bound on `.onnx` graph file size in bytes before reading/loading (`default 512 MB`).
    pub max_model_bytes: u64,
    /// Enable ONNX Runtime graph optimizations (`true` default).
    pub enable_graph_optimizations: bool,
    /// Enable ORT memory-pattern arena reuse across operators (`true` default for CPU/XNNPACK/CoreML; automatically disabled for DirectML).
    pub enable_memory_pattern: bool,
    /// Enable ORT ahead-of-time weight prepacking for Conv/MatMul/Gemm (`true` default).
    pub enable_prepacking: bool,
    /// Override intra-op threadpool spinning (`None` = auto: disabled on `LowResourceMobile` & `XNNPACK`, enabled on `Standard`/`HighSpec`).
    pub intra_op_spinning: Option<bool>,
    /// Maximum simultaneous loaded sessions before rejecting additional loads (`0` = tier default).
    pub max_loaded_sessions: usize,
    /// Hard upper bound on estimated resident ONNX model RSS in MiB (`0` = derived from `DeviceTier`).
    pub max_resident_model_rss_mb: u32,
    /// Automatically fall back to deterministic CPU execution when an accelerated EP fails or is disabled (`true` default).
    pub auto_fallback_to_cpu: bool,
    /// Maximum ONNX session replicas kept in a per-model pool for concurrent page workers
    /// (`0` = auto: scales to `DeviceTier::max_page_workers` on CPU/XNNPACK and `1` on GPU EPs).
    pub max_pool_replicas: usize,
}

impl Default for OrtSessionOptions {
    fn default() -> Self {
        Self {
            intra_threads: 0,
            inter_threads: 1,
            max_model_bytes: 512 * 1024 * 1024,
            enable_graph_optimizations: true,
            enable_memory_pattern: true,
            enable_prepacking: true,
            intra_op_spinning: None,
            max_loaded_sessions: 0,
            max_resident_model_rss_mb: 0,
            auto_fallback_to_cpu: true,
            max_pool_replicas: 0,
        }
    }
}

//! Local ONNX Runtime (`ort`) wrapper, hardware capability probing, and dynamic EP routing (`ADR-006`).
//!
//! Zero network dependencies permitted (`REQ-AI-001`, `REQ-SEC-001`).

pub mod ep;
pub mod extensions;
pub mod hardware;
pub mod intelligence;
pub mod model_selector;
pub mod pruning;
pub mod runtime;
pub mod types;

pub use ep::{
    compare_tensor_maps, evaluate_parity_and_speed_gate, plan_ep_candidates,
    probe_loaded_ort_providers, EpAttemptRecord, EpCandidatePlan, EpFallbackReason, EpLoadOutcome,
    EpParityReport, EpWarmupSpec, RuntimeProviderSupport,
};
pub use extensions::{
    validate_extension_descriptor, ExtensionCapabilityKind, ExtensionDescriptor, ExtractedField,
    ExtractionValueKind, IntelligenceExtensionRegistry, KeyValueExtractionRequest,
    KeyValueExtractionResult, KeyValueExtractorExtension, OfflineGlossaryTranslator,
    OfflineTranslatorExtension, OnnxKeyValueSalienceExtractor, OnnxTokenTranslatorExtension,
    OnnxTranslatorModelConfig, StructuredKeyValueExtractor, TranslatedSegment,
    TranslationInputSegment, TranslationRequest, TranslationResult,
};
pub use hardware::{
    classify_hardware_snapshot, probe_accelerator_capabilities, probe_cpu_capabilities,
    probe_hardware, probe_system_memory, AcceleratorCapabilities, CpuCapabilities,
    HardwareSnapshot, MemoryCapabilities,
};
pub use intelligence::{
    analyze_document_ir, analyze_document_text, analyze_document_with_runtime,
    classify_document_ir, classify_document_text, classify_document_with_onnx,
    extract_document_category_features, score_sentences_with_onnx, summarize_document_ir,
    summarize_document_pages, CategoryScore, DocumentCategory, DocumentClassificationResult,
    DocumentInput, DocumentIntelligenceConfig, DocumentIntelligenceReport, DocumentSummaryResult,
    InferenceBackendMode, OnnxDocumentModelsSpec, SummarySentence,
};
pub use model_selector::{
    default_max_loaded_sessions, estimate_onnx_runtime_ram_mb, plan_specialized_document_models,
    recommend_model_tier, select_adaptive_model_candidate, tier_distance_score,
    tier_priority_order, AdaptiveModelPolicy, AdaptiveSelectionDecision, DocumentComplexityHint,
    InstalledSpecializedCapabilities, ModelFootprintSpec, SpecializedPipelinePlan,
};
pub use pruning::{
    build_ort_pruning_report, export_ort_pruning_config, inspect_onnx_bytes, inspect_onnx_file,
    validate_model_against_allowed_ops, OnnxGraphSummary, OnnxOpsetId, OrtOptimizedGraphReport,
    OrtPruningConfigReport, FULL_ORT_CATALOG_OPERATOR_COUNT,
};
pub use runtime::{
    EpMicroBenchmarkEntry, EpMicroBenchmarkReport, InferenceRuntime, OrtRuntime,
    OrtSessionPoolStats,
};
pub use types::{
    ExecutionProviderKind, ExecutionProviderPref, HardwareProfile, ModelTierPref,
    OrtSessionOptions, SessionDescriptor, SessionId, TensorDataType, TensorMap, TensorSpec,
    TensorValue, VerifiedModelRef,
};

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-ai`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_subsystem_is_offline() {
        let info = subsystem_info();
        assert_eq!(info.name, "docintel-ai");
        assert!(!info.network_permitted);
    }
}

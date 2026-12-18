//! Offline pipeline orchestrator, bounded concurrency scheduler, SQLite checkpointing, and redacted logging.
//!
//! Zero network dependencies permitted.

pub mod batch_ocr;
pub mod image_ocr;
pub mod intelligence_pipeline;
pub mod logging;
pub mod ocr_pipeline;
pub mod output_validator;
pub mod pdf_ocr;
pub mod power;
pub mod profile;
pub mod scheduler;

pub use batch_ocr::{
    discover_supported_ocr_inputs, enqueue_batch_ocr_inputs, parse_companion_outputs_json,
    run_persistent_ocr_batch, BatchOcrConfig, BatchOcrRunReport, DiscoveredInputKind,
    DiscoveredOcrInput,
};
pub use docintel_ai as ai;
pub use docintel_image as image;
pub use docintel_ocr as ocr;
pub use docintel_pdf as pdf;
pub use docintel_reconstruct as reconstruct;
pub use docintel_storage as storage;
pub use image_ocr::{
    run_image_ocr_service, ImageOcrOutputArtifact, ImageOcrRequest, ImageOutputMode,
};
pub use intelligence_pipeline::{
    extract_pdf_key_values_and_translate_offline, summarize_and_classify_pdf_offline,
    PdfExtensionOptions, PdfExtensionPipelineResult, PdfIntelligencePipelineResult,
};
pub use logging::{
    sanitize_log_message, RedactedLogBuffer, RedactedLogEntry, RedactedPath, RedactedText,
    RedactedTracingSubscriber,
};
pub use ocr_pipeline::{
    add_ocr_text_layer_to_existing_pdf, build_searchable_pdf_with_ocr, index_ocr_pages_into_fts5,
    ocr_page_to_searchable_layer,
};
pub use output_validator::{
    validate_companion_export_file, validate_searchable_pdf_output, OcrExportFormat,
    OutputValidationReport,
};
pub use pdf_ocr::{
    apply_mrc_to_aligned_page, build_searchable_mrc_pdf_from_aligned_page,
    build_searchable_mrc_pdf_from_raw_scan, run_pdf_ocr_service, EnhancedMrcPageOutput, PdfOcrMode,
    PdfOcrOutputArtifact, PdfOcrProgress, PdfOcrRequest, PdfPageAction, PdfPageOcrSummary,
    PdfSynthesisMode,
};
pub use power::{
    classify_temperature_celsius, default_model_tier_for_device, evaluate_memory_pressure,
    evaluate_power_thermal_policy, parse_proc_status_vm_rss_bytes, parse_sysfs_power_and_thermal,
    probe_device_power_snapshot, sample_process_rss_bytes, BatteryStatus, DevicePowerSnapshot,
    EpPowerMode, MemoryPressureLevel, MemoryPressureStatus, OsPowerMonitor, PowerAndThermalMonitor,
    SimulatedPowerMonitor, ThermalState, ThrottlePolicyDecision, FAIR_THERMAL_COOLDOWN_MS,
    LOW_BATTERY_THRESHOLD_PCT, SERIOUS_THERMAL_COOLDOWN_MS,
};
pub use profile::{
    profile_synthesis_mode_for_profile, profile_to_companion_exports, profile_to_ep_pref,
    profile_to_ocr_options, profile_to_ocr_preprocess_config, profile_to_raster_compression,
    profile_to_reconstruct_configs, profile_to_synthesis_mode, ReconstructProfileConfigs,
};
pub use scheduler::{
    BoundedJobScheduler, JobExecutionReport, SchedulerConfig, ThermalJobExecutionReport,
};

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-core`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: false,
    }
}

/// Returns metadata for all offline subsystems orchestrated by `docintel-core`.
pub const fn orchestrated_subsystems() -> [SubsystemInfo; 7] {
    [
        docintel_types::subsystem_info(),
        docintel_storage::subsystem_info(),
        docintel_pdf::subsystem_info(),
        docintel_image::subsystem_info(),
        docintel_ai::subsystem_info(),
        docintel_ocr::subsystem_info(),
        docintel_reconstruct::subsystem_info(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_and_all_orchestrated_subsystems_are_offline() {
        assert!(!subsystem_info().network_permitted);
        let subs = orchestrated_subsystems();
        assert_eq!(subs.len(), 7);
        for sub in subs {
            assert!(
                !sub.network_permitted,
                "offline orchestrated crate `{}` must not permit network access",
                sub.name
            );
        }
    }
}

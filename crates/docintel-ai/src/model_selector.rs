//! Adaptive model quality tier selection (`Tiny` / `Standard` / `Accurate`) and peak RSS
//! budget enforcement across [`DeviceTier`] hardware profiles (`REQ-AI-004`, `0.2.4`).

use docintel_types::{DeviceTier, DocIntelError, DocIntelResult};
use serde::{Deserialize, Serialize};

use crate::types::{HardwareProfile, ModelTierPref};

/// Conservative multiplier converting `.onnx` disk weight bytes into active runtime RAM (`weights + arena`).
const ONNX_RAM_EXPANSION_NUM: u64 = 5;
const ONNX_RAM_EXPANSION_DEN: u64 = 2;
const BYTES_PER_MIB: u64 = 1024 * 1024;
/// Minimum runtime RAM footprint attributed to any live initialized ONNX session.
const MIN_SESSION_RAM_MB: u32 = 4;

/// Estimates active runtime RAM footprint (`MiB`) for loading an ONNX model of `disk_bytes`.
pub fn estimate_onnx_runtime_ram_mb(disk_bytes: u64) -> u32 {
    if disk_bytes == 0 {
        return 0;
    }
    let expanded_bytes = disk_bytes
        .saturating_mul(ONNX_RAM_EXPANSION_NUM)
        .div_ceil(ONNX_RAM_EXPANSION_DEN);
    let mib = expanded_bytes.div_ceil(BYTES_PER_MIB);
    u32::try_from(mib)
        .unwrap_or(u32::MAX)
        .max(MIN_SESSION_RAM_MB)
}

/// Returns the default maximum simultaneous resident ONNX sessions allowed per [`DeviceTier`].
pub const fn default_max_loaded_sessions(tier: DeviceTier) -> usize {
    match tier {
        DeviceTier::LowResourceMobile => 2,
        DeviceTier::StandardMobileOrLaptop => 6,
        DeviceTier::HighSpecDesktop => 16,
    }
}

/// Candidate ONNX model descriptor with storage size and estimated runtime RAM footprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFootprintSpec {
    /// Logical model identifier (e.g., `"ppocr-v4-det-tiny"`).
    pub model_id: String,
    /// Footprint / accuracy tier (`Tiny`, `Standard`, or `Accurate`).
    pub tier: ModelTierPref,
    /// Compressed/serialized `.onnx` file size on disk in bytes.
    pub disk_bytes: u64,
    /// Estimated peak RAM (`MiB`) required while session is resident.
    pub estimated_runtime_ram_mb: u32,
}

impl ModelFootprintSpec {
    /// Constructs a [`ModelFootprintSpec`] with explicit runtime RAM footprint estimate.
    pub fn new(
        model_id: impl Into<String>,
        tier: ModelTierPref,
        disk_bytes: u64,
        estimated_runtime_ram_mb: u32,
    ) -> Self {
        Self {
            model_id: model_id.into(),
            tier,
            disk_bytes,
            estimated_runtime_ram_mb: estimated_runtime_ram_mb.max(MIN_SESSION_RAM_MB),
        }
    }

    /// Constructs a [`ModelFootprintSpec`] deriving conservative runtime RAM from `disk_bytes`.
    pub fn from_disk_bytes(
        model_id: impl Into<String>,
        tier: ModelTierPref,
        disk_bytes: u64,
    ) -> Self {
        Self {
            model_id: model_id.into(),
            tier,
            disk_bytes,
            estimated_runtime_ram_mb: estimate_onnx_runtime_ram_mb(disk_bytes),
        }
    }
}

/// Policy controlling adaptive model tier selection and RSS ceiling enforcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdaptiveModelPolicy {
    /// Optional explicit user override (`None` = auto-recommend from [`HardwareProfile`]).
    pub requested_tier: Option<ModelTierPref>,
    /// Allow automatic graceful downgrade (`Accurate -> Standard -> Tiny`) when RSS headroom is tight (`true` default).
    pub allow_tier_downgrade: bool,
    /// Safety reserve (`MiB`) subtracted from `peak_rss_budget_mb` for UI/PDF buffers (`default 64 MiB`).
    pub reserve_rss_headroom_mb: u32,
    /// Runtime RSS (`MiB`) already consumed by active resident AI sessions.
    pub active_resident_rss_mb: u32,
}

impl Default for AdaptiveModelPolicy {
    fn default() -> Self {
        Self {
            requested_tier: None,
            allow_tier_downgrade: true,
            reserve_rss_headroom_mb: 64,
            active_resident_rss_mb: 0,
        }
    }
}

/// Deterministic adaptive model selection outcome and RSS budget telemetry (`REQ-AI-004`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdaptiveSelectionDecision {
    /// Selected model footprint tier (`Tiny` on Tier A / low RAM).
    pub selected_tier: ModelTierPref,
    /// Chosen candidate `model_id` when evaluating a candidate list (`None` for tier-only planning).
    pub selected_model_id: Option<String>,
    /// Hardware [`DeviceTier`] RSS ceiling in MiB (`450 / 900 / 3072`).
    pub rss_budget_mb: u32,
    /// Effective usable model RSS ceiling after safety reserve and live available RAM clamp.
    pub effective_model_rss_ceiling_mb: u32,
    /// Maximum simultaneous ONNX sessions permitted for this tier.
    pub max_loaded_sessions: usize,
    /// Estimated total AI resident RSS (`active_resident_rss_mb + chosen_model_ram_mb`).
    pub estimated_total_rss_mb: u32,
    /// Remaining AI model RSS headroom inside `effective_model_rss_ceiling_mb`.
    pub remaining_rss_budget_mb: u32,
    /// Original target tier if memory constraints triggered automatic downgrade.
    pub downgraded_from_tier: Option<ModelTierPref>,
    /// Non-sensitive explanation for audit/inspector visibility.
    pub selection_reason: String,
}

/// Returns the default adaptive model tier recommended directly from hardware & RAM probes.
pub const fn recommend_model_tier(profile: &HardwareProfile) -> ModelTierPref {
    profile.recommended_model_tier
}

/// Returns candidate tiers ordered by preference starting from `target`.
pub fn tier_priority_order(target: ModelTierPref, allow_downgrade: bool) -> Vec<ModelTierPref> {
    if !allow_downgrade {
        return vec![target];
    }
    match target {
        ModelTierPref::Accurate => vec![
            ModelTierPref::Accurate,
            ModelTierPref::Standard,
            ModelTierPref::Tiny,
        ],
        ModelTierPref::Standard => vec![ModelTierPref::Standard, ModelTierPref::Tiny],
        ModelTierPref::Tiny => vec![ModelTierPref::Tiny],
    }
}

/// Computes the affinity rank (`0` = exact match, smaller is better) when matching an artifact's
/// tagged tier against `target`. Smaller-than-target tiers are preferred over larger-than-target tiers
/// so low-RAM devices never accidentally upgrade into heavier weights.
pub fn tier_distance_score(candidate: Option<ModelTierPref>, target: ModelTierPref) -> i32 {
    let rank = |t: ModelTierPref| -> i32 {
        match t {
            ModelTierPref::Tiny => 0,
            ModelTierPref::Standard => 1,
            ModelTierPref::Accurate => 2,
        }
    };
    let Some(c) = candidate else {
        return 10;
    };
    let diff = rank(c) - rank(target);
    if diff == 0 {
        0
    } else if diff < 0 {
        diff.abs()
    } else {
        // Penalize exceeding target tier more heavily than falling back to a smaller tier.
        diff * 4
    }
}

/// Selects the optimal adaptive [`ModelTierPref`] and candidate model matching `profile`
/// while strictly obeying RSS and live available memory budgets (`REQ-AI-004`).
pub fn select_adaptive_model_candidate(
    profile: &HardwareProfile,
    candidates: &[ModelFootprintSpec],
    policy: &AdaptiveModelPolicy,
) -> DocIntelResult<AdaptiveSelectionDecision> {
    let rss_budget_mb = profile.peak_rss_budget_mb;
    let max_loaded_sessions = default_max_loaded_sessions(profile.device_tier);

    // Clamp model budget against both Tier RSS ceiling (minus safety reserve) and live OS available RAM.
    let reserve_clamped = rss_budget_mb.saturating_sub(policy.reserve_rss_headroom_mb);
    let avail_ram_mb = u32::try_from(profile.memory.available_ram_mb).unwrap_or(u32::MAX);
    let os_headroom = avail_ram_mb.saturating_sub(policy.reserve_rss_headroom_mb.min(avail_ram_mb));
    let effective_model_rss_ceiling_mb = if profile.memory.os_probe_verified {
        reserve_clamped.min(os_headroom)
    } else {
        reserve_clamped
    };

    let auto_tier = recommend_model_tier(profile);
    let initial_target = policy.requested_tier.unwrap_or(auto_tier);

    // Tier-only planning when no concrete model files are enumerated yet.
    if candidates.is_empty() {
        let mut selected_tier = initial_target;
        let mut downgraded_from_tier = None;

        if !policy.allow_tier_downgrade
            && selected_tier != ModelTierPref::Tiny
            && effective_model_rss_ceiling_mb < tier_min_budget_hint_mb(selected_tier)
        {
            return Err(DocIntelError::limit_exceeded(
                "max_model_rss_budget_mb",
                u64::from(tier_min_budget_hint_mb(selected_tier)),
                u64::from(effective_model_rss_ceiling_mb),
            ));
        }

        if policy.allow_tier_downgrade {
            for candidate_tier in tier_priority_order(initial_target, true) {
                let remaining =
                    effective_model_rss_ceiling_mb.saturating_sub(policy.active_resident_rss_mb);
                if candidate_tier == ModelTierPref::Tiny
                    || remaining >= tier_min_budget_hint_mb(candidate_tier)
                {
                    if candidate_tier != initial_target {
                        downgraded_from_tier = Some(initial_target);
                    }
                    selected_tier = candidate_tier;
                    break;
                }
            }
        }

        return Ok(AdaptiveSelectionDecision {
            selected_tier,
            selected_model_id: None,
            rss_budget_mb,
            effective_model_rss_ceiling_mb,
            max_loaded_sessions,
            estimated_total_rss_mb: policy.active_resident_rss_mb,
            remaining_rss_budget_mb: effective_model_rss_ceiling_mb
                .saturating_sub(policy.active_resident_rss_mb),
            downgraded_from_tier,
            selection_reason: format!(
                "tier-only plan selected {selected_tier:?} inside {effective_model_rss_ceiling_mb} MiB ceiling"
            ),
        });
    }

    let search_order = tier_priority_order(initial_target, policy.allow_tier_downgrade);
    let mut best_rejected_rss: Option<u32> = None;

    for tier in &search_order {
        // Pick the highest-fidelity (largest within budget) fitting candidate at this tier.
        let mut fitting: Vec<&ModelFootprintSpec> = candidates
            .iter()
            .filter(|c| c.tier == *tier)
            .filter(|c| {
                let total = policy
                    .active_resident_rss_mb
                    .saturating_add(c.estimated_runtime_ram_mb);
                if total <= effective_model_rss_ceiling_mb {
                    true
                } else {
                    best_rejected_rss =
                        Some(best_rejected_rss.map_or(total, |prev| prev.min(total)));
                    false
                }
            })
            .collect();

        if !fitting.is_empty() {
            fitting.sort_by(|a, b| {
                b.estimated_runtime_ram_mb
                    .cmp(&a.estimated_runtime_ram_mb)
                    .then_with(|| a.model_id.cmp(&b.model_id))
            });
            let chosen = fitting[0];
            let estimated_total_rss_mb = policy
                .active_resident_rss_mb
                .saturating_add(chosen.estimated_runtime_ram_mb);
            let remaining_rss_budget_mb =
                effective_model_rss_ceiling_mb.saturating_sub(estimated_total_rss_mb);
            let downgraded_from_tier = if *tier != initial_target {
                Some(initial_target)
            } else {
                None
            };
            return Ok(AdaptiveSelectionDecision {
                selected_tier: *tier,
                selected_model_id: Some(chosen.model_id.clone()),
                rss_budget_mb,
                effective_model_rss_ceiling_mb,
                max_loaded_sessions,
                estimated_total_rss_mb,
                remaining_rss_budget_mb,
                downgraded_from_tier,
                selection_reason: format!(
                    "selected '{}' ({:?}, est {} MiB RAM; total {} / {} MiB ceiling)",
                    chosen.model_id,
                    tier,
                    chosen.estimated_runtime_ram_mb,
                    estimated_total_rss_mb,
                    effective_model_rss_ceiling_mb
                ),
            });
        }
    }

    let smallest_observed = best_rejected_rss.unwrap_or(
        candidates
            .iter()
            .map(|c| {
                policy
                    .active_resident_rss_mb
                    .saturating_add(c.estimated_runtime_ram_mb)
            })
            .min()
            .unwrap_or(policy.active_resident_rss_mb),
    );
    Err(DocIntelError::limit_exceeded(
        "max_model_rss_budget_mb",
        u64::from(smallest_observed),
        u64::from(effective_model_rss_ceiling_mb),
    ))
}

const fn tier_min_budget_hint_mb(tier: ModelTierPref) -> u32 {
    match tier {
        ModelTierPref::Tiny => 48,
        ModelTierPref::Standard => 256,
        ModelTierPref::Accurate => 1_024,
    }
}

/// Document complexity signals used to select specialized local OCR, layout, table, and
/// unwarping stages dynamically per document/page without cloud calls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentComplexityHint {
    /// Page or document contains diagrams, flowcharts, Venn graphics, or embedded figures.
    pub has_diagrams_or_figures: bool,
    /// Page or document contains ruled or borderless tables.
    pub has_tables: bool,
    /// Page exhibits camera tilt, book-spine curvature, or shadow gradients.
    pub is_curved_or_shaded_scan: bool,
    /// Page uses multi-column layout or dense academic typography.
    pub is_multi_column_or_dense: bool,
    /// Total pages in the target job (guides RSS/throughput trade-off on low-RAM tiers).
    pub page_count: u32,
}

/// Summary of verified permissive local ONNX models currently installed in `LocalModelCatalog`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledSpecializedCapabilities {
    /// At least one verified OCR bundle (`det` + `rec` + `dict`) is installed.
    pub has_ocr_bundle: bool,
    /// Verified `PP-DocLayout` / `DocLayout-YOLO` / `PP-PicoDet` ONNX layout model is installed.
    pub has_layout_model: bool,
    /// Verified table-structure ONNX model (`SLANet` / `PP-Structure`) is installed.
    pub has_table_structure_model: bool,
    /// Verified page-unwarping ONNX model (`UVDoc` / `DewarpNet`) is installed.
    pub has_unwarp_model: bool,
}

/// Deterministic complexity-aware execution plan combining hardware RSS ceilings, installed
/// local models, and document complexity signals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecializedPipelinePlan {
    /// Chosen OCR accuracy tier bounded by hardware RAM & complexity.
    pub ocr_tier: ModelTierPref,
    /// Recommended DBNet detector maximum side length (`640` / `960` / `1280`).
    pub det_max_side_px: u32,
    /// Enable optional local ONNX layout detector when installed & within RSS budget.
    pub enable_neural_layout: bool,
    /// Enable optional local ONNX table-structure recognizer when installed & within RSS budget.
    pub enable_neural_table_structure: bool,
    /// Enable cylindrical book-spine dewarp + shadow flattening preprocessing.
    pub enable_spine_dewarp: bool,
    /// Enable per-region `#FFFFFF` Stream-A preservation for uncertain/garbled regions.
    pub enable_region_level_preservation: bool,
    /// Concise non-sensitive audit rationale.
    pub rationale: String,
}

/// Plans which specialized local AI models and restoration stages to activate based on
/// [`HardwareProfile`], [`DocumentComplexityHint`], installed models, and optional user tier override.
#[must_use]
pub fn plan_specialized_document_models(
    hardware: &HardwareProfile,
    complexity: &DocumentComplexityHint,
    installed: &InstalledSpecializedCapabilities,
    requested_tier: Option<ModelTierPref>,
) -> SpecializedPipelinePlan {
    let base_tier = requested_tier.unwrap_or(hardware.recommended_model_tier);
    let complex_doc = complexity.has_diagrams_or_figures
        || complexity.has_tables
        || complexity.is_multi_column_or_dense;
    let ocr_tier = match (hardware.device_tier, base_tier, complex_doc) {
        (DeviceTier::LowResourceMobile, _, _) => ModelTierPref::Tiny,
        (DeviceTier::StandardMobileOrLaptop, ModelTierPref::Accurate, _) => ModelTierPref::Standard,
        (DeviceTier::HighSpecDesktop, ModelTierPref::Standard, true)
            if requested_tier.is_none() =>
        {
            ModelTierPref::Accurate
        }
        (_, tier, _) => tier,
    };
    let det_max_side_px = match ocr_tier {
        ModelTierPref::Tiny => 640,
        ModelTierPref::Standard => 960,
        ModelTierPref::Accurate => 1_280,
    };
    let has_headroom_for_aux = hardware.peak_rss_budget_mb >= 900;
    let enable_neural_layout = installed.has_layout_model && has_headroom_for_aux && complex_doc;
    let enable_neural_table_structure =
        installed.has_table_structure_model && has_headroom_for_aux && complexity.has_tables;
    let enable_spine_dewarp = complexity.is_curved_or_shaded_scan;
    let enable_region_level_preservation =
        complexity.has_diagrams_or_figures || complexity.is_curved_or_shaded_scan;

    let rationale = format!(
        "tier={ocr_tier:?} det={det_max_side_px}px layout_onnx={enable_neural_layout} table_onnx={enable_neural_table_structure} dewarp={enable_spine_dewarp} region_preserve={enable_region_level_preservation}"
    );
    SpecializedPipelinePlan {
        ocr_tier,
        det_max_side_px,
        enable_neural_layout,
        enable_neural_table_structure,
        enable_spine_dewarp,
        enable_region_level_preservation,
        rationale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{
        classify_hardware_snapshot, AcceleratorCapabilities, CpuCapabilities, HardwareSnapshot,
        MemoryCapabilities,
    };
    use crate::types::ExecutionProviderKind;

    #[test]
    fn specialized_model_planner_adapts_to_complexity_hardware_and_installed_bundles() {
        let mut desktop = snapshot_with_ram(16_384, 10_000, 12);
        desktop.device_tier = DeviceTier::HighSpecDesktop;
        desktop.peak_rss_budget_mb = 3_072;
        desktop.recommended_model_tier = ModelTierPref::Accurate;
        let mobile = snapshot_with_ram(2_048, 800, 4);
        let complex = DocumentComplexityHint {
            has_diagrams_or_figures: true,
            has_tables: true,
            is_curved_or_shaded_scan: true,
            is_multi_column_or_dense: true,
            page_count: 351,
        };
        let installed = InstalledSpecializedCapabilities {
            has_ocr_bundle: true,
            has_layout_model: true,
            has_table_structure_model: true,
            has_unwarp_model: false,
        };

        let desk_plan = plan_specialized_document_models(&desktop, &complex, &installed, None);
        assert_eq!(desk_plan.ocr_tier, ModelTierPref::Accurate);
        assert_eq!(desk_plan.det_max_side_px, 1_280);
        assert!(desk_plan.enable_neural_layout);
        assert!(desk_plan.enable_neural_table_structure);
        assert!(desk_plan.enable_spine_dewarp);
        assert!(desk_plan.enable_region_level_preservation);

        let mob_plan = plan_specialized_document_models(&mobile, &complex, &installed, None);
        assert_eq!(mob_plan.ocr_tier, ModelTierPref::Tiny);
        assert_eq!(mob_plan.det_max_side_px, 640);
        assert!(!mob_plan.enable_neural_layout);
        assert!(!mob_plan.enable_neural_table_structure);
    }

    fn snapshot_with_ram(total_ram_mb: u64, available_ram_mb: u64, cores: u32) -> HardwareProfile {
        let snap = HardwareSnapshot {
            cpu: CpuCapabilities {
                arch: "aarch64".to_string(),
                os: "android".to_string(),
                logical_cores: cores,
                physical_cores_est: (cores / 2).max(1),
                simd_features: vec!["neon".to_string()],
                has_fast_simd: true,
            },
            memory: MemoryCapabilities {
                total_ram_mb,
                available_ram_mb,
                memory_load_pct: 60,
                os_probe_verified: true,
            },
            accelerators: AcceleratorCapabilities {
                directml_supported: false,
                coreml_supported: false,
                xnnpack_supported: true,
                npu_detected: false,
                adapter_labels: Vec::new(),
            },
        };
        classify_hardware_snapshot(&snap)
    }

    #[test]
    fn low_ram_profile_auto_selects_tiny_tier_and_respects_rss_budget() -> DocIntelResult<()> {
        // Tier A: 3 GB RAM, 1.2 GB available => 450 MiB peak RSS budget, Tiny recommended.
        let low_ram = snapshot_with_ram(3_072, 1_200, 4);
        assert_eq!(low_ram.device_tier, DeviceTier::LowResourceMobile);
        assert_eq!(low_ram.recommended_model_tier, ModelTierPref::Tiny);
        assert_eq!(low_ram.peak_rss_budget_mb, 450);

        let candidates = vec![
            ModelFootprintSpec::from_disk_bytes(
                "ocr-accurate-fp32",
                ModelTierPref::Accurate,
                240 * 1024 * 1024,
            ),
            ModelFootprintSpec::from_disk_bytes(
                "ocr-standard-fp16",
                ModelTierPref::Standard,
                180 * 1024 * 1024,
            ),
            ModelFootprintSpec::from_disk_bytes(
                "ocr-tiny-int8",
                ModelTierPref::Tiny,
                24 * 1024 * 1024,
            ),
        ];

        // 1. Default policy auto-selects Tiny cleanly within 450 MiB RSS budget.
        let auto = select_adaptive_model_candidate(
            &low_ram,
            &candidates,
            &AdaptiveModelPolicy::default(),
        )?;
        assert_eq!(auto.selected_tier, ModelTierPref::Tiny);
        assert_eq!(auto.selected_model_id.as_deref(), Some("ocr-tiny-int8"));
        assert!(auto.estimated_total_rss_mb <= auto.rss_budget_mb);
        assert!(auto.downgraded_from_tier.is_none());

        // 2. User requesting Accurate on Tier A with allow_tier_downgrade=true downgrades safely to Tiny.
        let downgraded = select_adaptive_model_candidate(
            &low_ram,
            &candidates,
            &AdaptiveModelPolicy {
                requested_tier: Some(ModelTierPref::Accurate),
                allow_tier_downgrade: true,
                ..AdaptiveModelPolicy::default()
            },
        )?;
        assert_eq!(downgraded.selected_tier, ModelTierPref::Tiny);
        assert_eq!(
            downgraded.selected_model_id.as_deref(),
            Some("ocr-tiny-int8")
        );
        assert_eq!(
            downgraded.downgraded_from_tier,
            Some(ModelTierPref::Accurate)
        );
        assert!(downgraded.estimated_total_rss_mb <= 450);

        // 3. Disallowing downgrade when requested tier exceeds 450 MiB RSS fails explicitly.
        let strict_err = select_adaptive_model_candidate(
            &low_ram,
            &candidates,
            &AdaptiveModelPolicy {
                requested_tier: Some(ModelTierPref::Accurate),
                allow_tier_downgrade: false,
                ..AdaptiveModelPolicy::default()
            },
        );
        assert!(matches!(
            strict_err,
            Err(DocIntelError::ResourceLimitExceeded {
                limit_name,
                ..
            }) if limit_name == "max_model_rss_budget_mb"
        ));

        Ok(())
    }

    #[test]
    fn high_spec_desktop_selects_accurate_unless_active_rss_forces_downgrade() -> DocIntelResult<()>
    {
        let mut desktop = snapshot_with_ram(16_384, 8_192, 12);
        // Simulate non-mobile OS for desktop Tier C classification.
        desktop.cpu.os = "windows".to_string();
        let desktop = classify_hardware_snapshot(&HardwareSnapshot {
            cpu: desktop.cpu,
            memory: desktop.memory,
            accelerators: AcceleratorCapabilities {
                directml_supported: true,
                coreml_supported: false,
                xnnpack_supported: true,
                npu_detected: false,
                adapter_labels: vec!["DirectML".to_string()],
            },
        });
        assert_eq!(desktop.device_tier, DeviceTier::HighSpecDesktop);
        assert_eq!(desktop.recommended_model_tier, ModelTierPref::Accurate);
        assert!(desktop
            .available_providers
            .contains(&ExecutionProviderKind::Cpu));

        let candidates = vec![
            ModelFootprintSpec::new(
                "ocr-accurate",
                ModelTierPref::Accurate,
                400 * 1024 * 1024,
                1_000,
            ),
            ModelFootprintSpec::new(
                "ocr-standard",
                ModelTierPref::Standard,
                120 * 1024 * 1024,
                300,
            ),
            ModelFootprintSpec::new("ocr-tiny", ModelTierPref::Tiny, 20 * 1024 * 1024, 50),
        ];

        // Idle desktop chooses Accurate.
        let idle = select_adaptive_model_candidate(
            &desktop,
            &candidates,
            &AdaptiveModelPolicy::default(),
        )?;
        assert_eq!(idle.selected_tier, ModelTierPref::Accurate);
        assert_eq!(idle.selected_model_id.as_deref(), Some("ocr-accurate"));

        // With 2,500 MiB already resident against 3,072 MiB ceiling (3,008 usable), downgrades to Standard.
        let busy = select_adaptive_model_candidate(
            &desktop,
            &candidates,
            &AdaptiveModelPolicy {
                active_resident_rss_mb: 2_500,
                ..AdaptiveModelPolicy::default()
            },
        )?;
        assert_eq!(busy.selected_tier, ModelTierPref::Standard);
        assert_eq!(busy.downgraded_from_tier, Some(ModelTierPref::Accurate));
        assert!(busy.estimated_total_rss_mb <= 3_072);

        // When resident load leaves only 20 MiB (< smallest 50 MiB candidate), returns ResourceLimitExceeded.
        let exhausted = select_adaptive_model_candidate(
            &desktop,
            &candidates,
            &AdaptiveModelPolicy {
                active_resident_rss_mb: 2_990,
                ..AdaptiveModelPolicy::default()
            },
        );
        assert!(exhausted.is_err());

        // Tier distance ordering prefers Tiny fallback over bloated Accurate when targeting Tiny.
        assert!(
            tier_distance_score(Some(ModelTierPref::Tiny), ModelTierPref::Tiny)
                < tier_distance_score(Some(ModelTierPref::Accurate), ModelTierPref::Tiny)
        );
        Ok(())
    }
}

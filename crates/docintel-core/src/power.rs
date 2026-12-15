//! Cross-platform battery/power probing, thermal throttling policy evaluation,
//! and simulated thermal-stress monitor abstractions (`REQ-PERF-004`, `0.2.4` Section 4.2).
//!
//! Zero network dependencies.

use std::sync::Mutex;
use std::time::Duration;

use docintel_ai::{ExecutionProviderPref, ModelTierPref};
use docintel_types::DeviceTier;

/// Default inter-page cooldown (`50 ms`) applied during `Serious` thermal or low-battery throttling (`0.2.4`).
pub const SERIOUS_THERMAL_COOLDOWN_MS: u64 = 50;

/// Mild inter-page cooldown (`15 ms`) applied during `Fair` thermal elevation.
pub const FAIR_THERMAL_COOLDOWN_MS: u64 = 15;

/// Low-battery charge percentage threshold (`< 20%` unplugged) triggering conservative throttling (`0.2.4`).
pub const LOW_BATTERY_THRESHOLD_PCT: u8 = 20;

/// Memory pressure utilization bands relative to active [`DeviceTier::peak_rss_mb`] (`REQ-PERF-001`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemoryPressureLevel {
    /// Resident working set safely below 75% of the active tier RSS ceiling.
    Normal,
    /// Resident working set >= 75% of budget; force single-worker streaming (`max_workers = 1`).
    Elevated,
    /// Resident working set >= 92% of budget; pause further dispatch at SQLite checkpoint to avoid OOM.
    Critical,
}

/// Process resident working-set telemetry & evaluated pressure band (`REQ-PERF-001`, `REQ-PERF-005`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MemoryPressureStatus {
    /// Current OS process resident working set in megabytes (`0.0` if probe unavailable).
    pub process_rss_mb: f64,
    /// Target RSS budget in mebibytes (`DeviceTier::peak_rss_mb` or explicit override).
    pub budget_rss_mb: u32,
    /// Percentage of budget currently occupied (`0.0..`).
    pub utilization_pct: f32,
    /// Discrete evaluated pressure band.
    pub level: MemoryPressureLevel,
}

/// Device thermal state aligned with Android `PowerManager` and Apple `NSProcessInfo.ThermalState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ThermalState {
    /// Normal operating thermals; full device-tier concurrency allowed.
    Nominal,
    /// Slightly elevated temperature; cap concurrency softly and insert mild pacing.
    Fair,
    /// Serious thermal throttling; clamp workers to `1`, add `50 ms` cooldown, prefer `Tiny` models.
    Serious,
    /// Critical thermal condition; pause background queues cleanly with SQLite checkpoints until cooled.
    Critical,
}

/// Hardware EP power preference recommended under current battery/thermal telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpPowerMode {
    /// Prefer maximum sustained throughput (AC power / desktop / `Nominal`).
    HighPerformance,
    /// Balanced latency vs power draw.
    Balanced,
    /// Minimum power envelope (`Tiny` models + single worker + DirectML/CoreML low-power hint).
    MinimumPower,
}

/// Host battery & AC line telemetry snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BatteryStatus {
    /// Battery charge percentage (`0..=100`) when a battery is present.
    pub charge_percent: Option<u8>,
    /// `Some(true)` when connected to external AC power, `Some(false)` when discharging on battery.
    pub on_ac_power: Option<bool>,
    /// `Some(true)` when OS Battery Saver / Low Power Mode is active.
    pub power_saver_enabled: Option<bool>,
    /// `true` when OS power telemetry was actively read from platform APIs.
    pub os_probe_verified: bool,
}

impl BatteryStatus {
    /// Returns `true` when device is unplugged below `20%` charge or OS Battery Saver is enabled.
    pub const fn is_low_or_power_saver(self) -> bool {
        if matches!(self.power_saver_enabled, Some(true)) {
            return true;
        }
        matches!(
            (self.charge_percent, self.on_ac_power),
            (Some(pct), Some(false)) if pct < LOW_BATTERY_THRESHOLD_PCT
        )
    }
}

/// Instantaneous battery, thermal, and process-RSS telemetry consumed by the scheduler & EP planner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DevicePowerSnapshot {
    /// Classified thermal severity level.
    pub thermal_state: ThermalState,
    /// Highest reported board/CPU thermal sensor temperature in degrees Celsius, if exposed by OS.
    pub max_temp_celsius: Option<f32>,
    /// Battery charge & AC line telemetry.
    pub battery: BatteryStatus,
    /// Optional OS process resident set size (`VmRSS` / Win32 working set) in bytes for memory-pressure backoff.
    pub process_rss_bytes: Option<u64>,
}

impl Default for DevicePowerSnapshot {
    fn default() -> Self {
        Self {
            thermal_state: ThermalState::Nominal,
            max_temp_celsius: None,
            battery: BatteryStatus::default(),
            process_rss_bytes: None,
        }
    }
}

/// Computed execution constraints enforcing `docs/architecture/0.2.4` Section 4.2 & memory pressure (`REQ-PERF-001`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThrottlePolicyDecision {
    /// Effective evaluated thermal level.
    pub thermal_state: ThermalState,
    /// Evaluated process RSS memory pressure band.
    pub memory_pressure: MemoryPressureLevel,
    /// Bounded worker ceiling (`>= 1`).
    pub max_workers: usize,
    /// Recommended inter-page cooldown in batch workloads.
    pub inter_page_cooldown: Duration,
    /// When `true` (`Critical` thermal state), checkpoint completed pages and pause background work cleanly.
    pub should_pause_for_critical_thermal: bool,
    /// When `true` (`Critical` RSS pressure >= 92% of tier cap), pause background dispatch cleanly before OOM.
    pub should_pause_for_memory_pressure: bool,
    /// Model tier recommendation (`Tiny` forced when thermally `Serious`/`Critical`, low battery, or elevated RSS).
    pub preferred_model_tier: ModelTierPref,
    /// Recommended hardware EP power preference.
    pub ep_power_mode: EpPowerMode,
    /// Target percentage (`0..=100`) of tile/bitmap cache ceiling to keep resident (`4.2.1`).
    pub recommended_tile_cache_pct: u8,
    /// Recommended ONNX intra-op thread count per inference session avoiding oversubscription (`4.2.1`).
    pub recommended_ort_intra_threads: usize,
    /// Non-sensitive human-readable policy explanation for structured logs/diagnostics.
    pub reason: String,
}

impl ThrottlePolicyDecision {
    /// Adapts a requested [`ExecutionProviderPref`] under battery/thermal/RSS throttling (`4.2.1`).
    pub fn recommended_execution_provider(
        &self,
        requested: ExecutionProviderPref,
    ) -> ExecutionProviderPref {
        if self.should_pause_for_critical_thermal
            || self.should_pause_for_memory_pressure
            || self.thermal_state >= ThermalState::Serious
        {
            return ExecutionProviderPref::CpuOnly;
        }
        if self.ep_power_mode == EpPowerMode::MinimumPower {
            return match requested {
                ExecutionProviderPref::Auto
                | ExecutionProviderPref::DirectML
                | ExecutionProviderPref::CoreML => ExecutionProviderPref::CpuOnly,
                other => other,
            };
        }
        requested
    }
}

/// Maps a temperature reading in degrees Celsius to a conservative [`ThermalState`].
pub fn classify_temperature_celsius(temp_c: f32) -> ThermalState {
    if !temp_c.is_finite() {
        return ThermalState::Nominal;
    }
    if temp_c >= 95.0 {
        ThermalState::Critical
    } else if temp_c >= 82.0 {
        ThermalState::Serious
    } else if temp_c >= 68.0 {
        ThermalState::Fair
    } else {
        ThermalState::Nominal
    }
}

/// Maps a [`DeviceTier`] to its default nominal [`ModelTierPref`].
pub const fn default_model_tier_for_device(tier: DeviceTier) -> ModelTierPref {
    match tier {
        DeviceTier::LowResourceMobile => ModelTierPref::Tiny,
        DeviceTier::StandardMobileOrLaptop => ModelTierPref::Standard,
        DeviceTier::HighSpecDesktop => ModelTierPref::Accurate,
    }
}

/// Parses `/proc/self/status` text for the `VmRSS` line and returns bytes (`None` if absent).
pub fn parse_proc_status_vm_rss_bytes(status_text: &str) -> Option<u64> {
    for line in status_text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

/// Samples live OS process resident working-set memory in bytes across Windows and POSIX hosts.
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn sample_process_rss_bytes() -> Option<u64> {
    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    let mut pmc = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        ..ProcessMemoryCounters::default()
    };
    // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle and `pmc` matches Win32
    // `PROCESS_MEMORY_COUNTERS` ABI layout with explicit byte length `cb`.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
    if ok != 0 {
        Some(pmc.working_set_size as u64)
    } else {
        None
    }
}

/// Samples live OS process resident working-set memory in bytes on Linux/Android via `/proc/self/status`.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn sample_process_rss_bytes() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_proc_status_vm_rss_bytes(&text)
}

/// Fallback RSS sampler on unsupported OS targets (e.g. Apple without FFI mach task_info binding).
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
pub fn sample_process_rss_bytes() -> Option<u64> {
    None
}

/// Evaluates [`MemoryPressureLevel`] from process RSS bytes relative to [`DeviceTier::peak_rss_mb`].
pub fn evaluate_memory_pressure(
    process_rss_bytes: Option<u64>,
    tier: DeviceTier,
    budget_override_mb: Option<u32>,
) -> MemoryPressureStatus {
    let budget_rss_mb = budget_override_mb
        .unwrap_or_else(|| tier.peak_rss_mb())
        .max(1);
    let rss_mb = process_rss_bytes.unwrap_or(0) as f64 / (1024.0 * 1024.0);
    let utilization_pct = ((rss_mb / f64::from(budget_rss_mb)) * 100.0) as f32;
    let level = if utilization_pct >= 92.0 {
        MemoryPressureLevel::Critical
    } else if utilization_pct >= 75.0 {
        MemoryPressureLevel::Elevated
    } else {
        MemoryPressureLevel::Normal
    };
    MemoryPressureStatus {
        process_rss_mb: rss_mb,
        budget_rss_mb,
        utilization_pct,
        level,
    }
}

/// Evaluates battery, thermal, and memory-pressure constraints into concrete worker, cooldown,
/// model-tier, and checkpoint-pause decisions (`REQ-PERF-001`, `REQ-PERF-004`, `0.2.4` Section 4.2).
///
/// Pass `user_model_pref = None` when the user has `"Auto"` adaptive tier selection enabled.
pub fn evaluate_power_thermal_policy(
    snapshot: &DevicePowerSnapshot,
    tier: DeviceTier,
    logical_cores: u32,
    user_model_pref: Option<ModelTierPref>,
) -> ThrottlePolicyDecision {
    let temp_state = snapshot
        .max_temp_celsius
        .map(classify_temperature_celsius)
        .unwrap_or(ThermalState::Nominal);
    let effective_thermal = if temp_state > snapshot.thermal_state {
        temp_state
    } else {
        snapshot.thermal_state
    };
    let mem_status = evaluate_memory_pressure(snapshot.process_rss_bytes, tier, None);
    let memory_pressure = mem_status.level;
    let critical_mem = memory_pressure == MemoryPressureLevel::Critical;
    let elevated_mem = memory_pressure == MemoryPressureLevel::Elevated;

    let low_battery = snapshot.battery.is_low_or_power_saver();
    let tier_workers = tier.max_page_workers(logical_cores).max(1) as usize;
    let nominal_ort_threads = ((logical_cores.max(1) as usize) / tier_workers).clamp(1, 4);
    let fair_ort_threads = ((logical_cores.max(1) as usize) / 2).clamp(1, 2);
    let resolved_nominal_tier =
        user_model_pref.unwrap_or_else(|| default_model_tier_for_device(tier));

    match effective_thermal {
        ThermalState::Critical => ThrottlePolicyDecision {
            thermal_state: ThermalState::Critical,
            memory_pressure,
            max_workers: 1,
            inter_page_cooldown: Duration::from_millis(SERIOUS_THERMAL_COOLDOWN_MS),
            should_pause_for_critical_thermal: true,
            should_pause_for_memory_pressure: critical_mem,
            preferred_model_tier: ModelTierPref::Tiny,
            ep_power_mode: EpPowerMode::MinimumPower,
            recommended_tile_cache_pct: 0,
            recommended_ort_intra_threads: 1,
            reason: "thermal state critical: pausing background batch cleanly at SQLite checkpoint"
                .to_owned(),
        },
        _ if critical_mem => ThrottlePolicyDecision {
            thermal_state: effective_thermal,
            memory_pressure,
            max_workers: 1,
            inter_page_cooldown: Duration::from_millis(SERIOUS_THERMAL_COOLDOWN_MS),
            should_pause_for_critical_thermal: false,
            should_pause_for_memory_pressure: true,
            preferred_model_tier: ModelTierPref::Tiny,
            ep_power_mode: EpPowerMode::MinimumPower,
            recommended_tile_cache_pct: 0,
            recommended_ort_intra_threads: 1,
            reason: "process RSS reached critical >=92% tier cap: pausing at SQLite checkpoint before OOM"
                .to_owned(),
        },
        ThermalState::Serious => ThrottlePolicyDecision {
            thermal_state: ThermalState::Serious,
            memory_pressure,
            max_workers: 1,
            inter_page_cooldown: Duration::from_millis(SERIOUS_THERMAL_COOLDOWN_MS),
            should_pause_for_critical_thermal: false,
            should_pause_for_memory_pressure: false,
            preferred_model_tier: ModelTierPref::Tiny,
            ep_power_mode: EpPowerMode::MinimumPower,
            recommended_tile_cache_pct: 25,
            recommended_ort_intra_threads: 1,
            reason: "thermal state serious: capping workers=1, cooldown=50ms, tiny model tier"
                .to_owned(),
        },
        _ if low_battery || elevated_mem => ThrottlePolicyDecision {
            thermal_state: effective_thermal,
            memory_pressure,
            max_workers: 1,
            inter_page_cooldown: Duration::from_millis(if low_battery {
                SERIOUS_THERMAL_COOLDOWN_MS
            } else {
                FAIR_THERMAL_COOLDOWN_MS
            }),
            should_pause_for_critical_thermal: false,
            should_pause_for_memory_pressure: false,
            preferred_model_tier: ModelTierPref::Tiny,
            ep_power_mode: EpPowerMode::MinimumPower,
            recommended_tile_cache_pct: if elevated_mem { 25 } else { 50 },
            recommended_ort_intra_threads: 1,
            reason: if low_battery {
                "low battery (<20% unplugged) or battery saver active: capping workers=1, cooldown=50ms, tiny model tier".to_owned()
            } else {
                "elevated RSS (>=75% tier cap): clamping concurrency to 1 worker and Tiny model tier".to_owned()
            },
        },
        ThermalState::Fair => ThrottlePolicyDecision {
            thermal_state: ThermalState::Fair,
            memory_pressure,
            max_workers: tier_workers.clamp(1, 2),
            inter_page_cooldown: Duration::from_millis(FAIR_THERMAL_COOLDOWN_MS),
            should_pause_for_critical_thermal: false,
            should_pause_for_memory_pressure: false,
            preferred_model_tier: match user_model_pref {
                None => match tier {
                    DeviceTier::LowResourceMobile => ModelTierPref::Tiny,
                    DeviceTier::StandardMobileOrLaptop | DeviceTier::HighSpecDesktop => {
                        ModelTierPref::Standard
                    }
                },
                Some(explicit) => explicit,
            },
            ep_power_mode: EpPowerMode::Balanced,
            recommended_tile_cache_pct: 50,
            recommended_ort_intra_threads: fair_ort_threads,
            reason: "thermal state fair: soft concurrency cap <=2 and 15ms inter-page pacing"
                .to_owned(),
        },
        ThermalState::Nominal => ThrottlePolicyDecision {
            thermal_state: ThermalState::Nominal,
            memory_pressure,
            max_workers: tier_workers,
            inter_page_cooldown: Duration::ZERO,
            should_pause_for_critical_thermal: false,
            should_pause_for_memory_pressure: false,
            preferred_model_tier: resolved_nominal_tier,
            ep_power_mode: if tier == DeviceTier::HighSpecDesktop
                && !matches!(snapshot.battery.on_ac_power, Some(false))
            {
                EpPowerMode::HighPerformance
            } else {
                EpPowerMode::Balanced
            },
            recommended_tile_cache_pct: 100,
            recommended_ort_intra_threads: nominal_ort_threads,
            reason: "thermal, battery, and RSS nominal: full tier concurrency".to_owned(),
        },
    }
}

/// Abstract telemetry source polled between pages by [`crate::scheduler::BoundedJobScheduler`].
pub trait PowerAndThermalMonitor: Send + Sync {
    /// Samples current battery and thermal telemetry.
    fn sample(&self) -> DevicePowerSnapshot;
}

/// Live OS power/thermal monitor backed by [`probe_device_power_snapshot`].
#[derive(Debug, Default, Clone, Copy)]
pub struct OsPowerMonitor;

impl PowerAndThermalMonitor for OsPowerMonitor {
    fn sample(&self) -> DevicePowerSnapshot {
        probe_device_power_snapshot()
    }
}

/// Thread-safe simulated power & thermal monitor for stress tests validating dynamic backoff
/// and checkpoint-resume transitions (`Nominal -> Serious -> Critical -> Nominal`).
#[derive(Debug)]
pub struct SimulatedPowerMonitor {
    state: Mutex<DevicePowerSnapshot>,
}

impl SimulatedPowerMonitor {
    /// Creates a simulated monitor starting at `initial`.
    pub fn new(initial: DevicePowerSnapshot) -> Self {
        Self {
            state: Mutex::new(initial),
        }
    }

    /// Updates the current simulated telemetry atomically (observed immediately by active workers).
    pub fn set_snapshot(&self, snapshot: DevicePowerSnapshot) {
        if let Ok(mut guard) = self.state.lock() {
            *guard = snapshot;
        }
    }

    /// Convenience helper transitioning thermal severity while keeping battery unchanged.
    pub fn set_thermal_state(&self, thermal_state: ThermalState, max_temp_celsius: Option<f32>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.thermal_state = thermal_state;
            guard.max_temp_celsius = max_temp_celsius;
        }
    }

    /// Convenience helper setting simulated OS process RSS bytes (in MiB) for memory-pressure tests.
    pub fn set_process_rss_mb(&self, rss_mb: Option<u64>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.process_rss_bytes = rss_mb.map(|m| m.saturating_mul(1024 * 1024));
        }
    }
}

impl PowerAndThermalMonitor for SimulatedPowerMonitor {
    fn sample(&self) -> DevicePowerSnapshot {
        self.state
            .lock()
            .map(|guard| *guard)
            .unwrap_or_else(|_| DevicePowerSnapshot::default())
    }
}

/// Parses Linux / Android sysfs power supply & thermal zone text tuples purely in Rust.
///
/// Each entry in `power_supplies` is `(online_opt_text, status_text, capacity_pct_text)`.
pub fn parse_sysfs_power_and_thermal(
    power_supplies: &[(&str, &str, &str)],
    thermal_millicelsius: &[i64],
) -> DevicePowerSnapshot {
    let mut on_ac_power: Option<bool> = None;
    let mut charge_percent: Option<u8> = None;
    let mut saw_any = false;

    for &(online_str, status_str, cap_str) in power_supplies {
        let online_trimmed = online_str.trim();
        if online_trimmed == "1" {
            on_ac_power = Some(true);
            saw_any = true;
        } else if online_trimmed == "0" && on_ac_power.is_none() {
            on_ac_power = Some(false);
            saw_any = true;
        }

        let status_lower = status_str.trim().to_ascii_lowercase();
        if status_lower == "discharging" {
            on_ac_power = Some(false);
            saw_any = true;
        } else if matches!(status_lower.as_str(), "charging" | "full" | "not charging") {
            on_ac_power = Some(true);
            saw_any = true;
        }

        if let Ok(cap) = cap_str.trim().parse::<u16>() {
            charge_percent = Some(u8::try_from(cap.min(100)).unwrap_or(100));
            saw_any = true;
        }
    }

    let max_temp_celsius = thermal_millicelsius
        .iter()
        .copied()
        .filter(|&mc| (-40_000..=150_000).contains(&mc))
        .map(|mc| mc as f32 / 1000.0)
        .reduce(f32::max);

    let thermal_state = max_temp_celsius
        .map(classify_temperature_celsius)
        .unwrap_or(ThermalState::Nominal);

    DevicePowerSnapshot {
        thermal_state,
        max_temp_celsius,
        battery: BatteryStatus {
            charge_percent,
            on_ac_power,
            power_saver_enabled: None,
            os_probe_verified: saw_any || max_temp_celsius.is_some(),
        },
        process_rss_bytes: None,
    }
}

/// Reads current host OS power/battery/thermal telemetry offline (`REQ-PERF-004`).
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn probe_device_power_snapshot() -> DevicePowerSnapshot {
    #[repr(C)]
    #[derive(Default)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    extern "system" {
        fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
    }

    let mut status = SystemPowerStatus::default();
    // SAFETY: `status` points to valid initialized `SYSTEM_POWER_STATUS` stack storage matching Win32 ABI.
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    if ok == 0 {
        return DevicePowerSnapshot {
            process_rss_bytes: sample_process_rss_bytes(),
            ..DevicePowerSnapshot::default()
        };
    }

    let on_ac_power = match status.ac_line_status {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    let charge_percent = if status.battery_life_percent <= 100 {
        Some(status.battery_life_percent)
    } else {
        None
    };
    // `SystemStatusFlag == 1` indicates Windows Battery Saver mode is ON.
    let power_saver_enabled = Some((status.system_status_flag & 1) != 0);

    DevicePowerSnapshot {
        thermal_state: ThermalState::Nominal,
        max_temp_celsius: None,
        battery: BatteryStatus {
            charge_percent,
            on_ac_power,
            power_saver_enabled,
            os_probe_verified: true,
        },
        process_rss_bytes: sample_process_rss_bytes(),
    }
}

/// Reads current Linux/Android OS battery and `/sys/class/thermal` zone temperatures offline.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn probe_device_power_snapshot() -> DevicePowerSnapshot {
    use std::fs;
    use std::path::Path;

    let mut supply_strings: Vec<(String, String, String)> = Vec::new();
    if let Ok(entries) = fs::read_dir(Path::new("/sys/class/power_supply")) {
        for entry in entries.flatten().take(16) {
            let dir = entry.path();
            let online = fs::read_to_string(dir.join("online")).unwrap_or_default();
            let status = fs::read_to_string(dir.join("status")).unwrap_or_default();
            let cap = fs::read_to_string(dir.join("capacity")).unwrap_or_default();
            if !online.is_empty() || !status.is_empty() || !cap.is_empty() {
                supply_strings.push((online, status, cap));
            }
        }
    }

    let mut temps_mc: Vec<i64> = Vec::new();
    if let Ok(entries) = fs::read_dir(Path::new("/sys/class/thermal")) {
        for entry in entries.flatten().take(32) {
            let p = entry.path().join("temp");
            if let Ok(raw) = fs::read_to_string(p) {
                if let Ok(mc) = raw.trim().parse::<i64>() {
                    temps_mc.push(mc);
                }
            }
        }
    }

    let supply_refs: Vec<(&str, &str, &str)> = supply_strings
        .iter()
        .map(|(o, s, c)| (o.as_str(), s.as_str(), c.as_str()))
        .collect();
    let mut snap = parse_sysfs_power_and_thermal(&supply_refs, &temps_mc);
    snap.process_rss_bytes = sample_process_rss_bytes();
    snap
}

/// Safe neutral power probe fallback on Apple targets (actual runtime notifications delivered by platform channel).
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
pub fn probe_device_power_snapshot() -> DevicePowerSnapshot {
    DevicePowerSnapshot {
        process_rss_bytes: sample_process_rss_bytes(),
        ..DevicePowerSnapshot::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thermal_and_low_battery_policies_match_0_2_4_budgets() {
        let nominal = DevicePowerSnapshot::default();
        let dec_nom =
            evaluate_power_thermal_policy(&nominal, DeviceTier::HighSpecDesktop, 12, None);
        assert_eq!(dec_nom.thermal_state, ThermalState::Nominal);
        assert!(dec_nom.max_workers >= 4);
        assert_eq!(dec_nom.inter_page_cooldown, Duration::ZERO);
        assert!(!dec_nom.should_pause_for_critical_thermal);
        assert_eq!(dec_nom.preferred_model_tier, ModelTierPref::Accurate);
        assert_eq!(dec_nom.ep_power_mode, EpPowerMode::HighPerformance);
        assert_eq!(dec_nom.recommended_tile_cache_pct, 100);
        assert!(dec_nom.recommended_ort_intra_threads >= 1);
        assert!(dec_nom.recommended_ort_intra_threads <= 4);
        assert_eq!(
            dec_nom.recommended_execution_provider(ExecutionProviderPref::Auto),
            ExecutionProviderPref::Auto
        );

        // Low battery (<20%, unplugged) caps workers=1, cooldown=50ms, prefers Tiny model
        let low_bat = DevicePowerSnapshot {
            thermal_state: ThermalState::Nominal,
            max_temp_celsius: Some(42.0),
            battery: BatteryStatus {
                charge_percent: Some(15),
                on_ac_power: Some(false),
                power_saver_enabled: Some(false),
                os_probe_verified: true,
            },
            ..DevicePowerSnapshot::default()
        };
        let dec_low = evaluate_power_thermal_policy(
            &low_bat,
            DeviceTier::HighSpecDesktop,
            12,
            Some(ModelTierPref::Accurate),
        );
        assert_eq!(dec_low.max_workers, 1);
        assert_eq!(dec_low.inter_page_cooldown, Duration::from_millis(50));
        assert_eq!(dec_low.preferred_model_tier, ModelTierPref::Tiny);
        assert_eq!(dec_low.ep_power_mode, EpPowerMode::MinimumPower);
        assert!(!dec_low.should_pause_for_critical_thermal);

        // High temperature escalates to Critical and pauses cleanly
        let crit = DevicePowerSnapshot {
            thermal_state: ThermalState::Fair,
            max_temp_celsius: Some(96.5),
            battery: BatteryStatus::default(),
            ..DevicePowerSnapshot::default()
        };
        let dec_crit = evaluate_power_thermal_policy(
            &crit,
            DeviceTier::StandardMobileOrLaptop,
            8,
            Some(ModelTierPref::Standard),
        );
        assert_eq!(dec_crit.thermal_state, ThermalState::Critical);
        assert!(dec_crit.should_pause_for_critical_thermal);
        assert_eq!(dec_crit.max_workers, 1);
        assert_eq!(dec_crit.preferred_model_tier, ModelTierPref::Tiny);
        assert_eq!(dec_crit.recommended_tile_cache_pct, 0);
        assert_eq!(dec_crit.recommended_ort_intra_threads, 1);
        assert_eq!(
            dec_crit.recommended_execution_provider(ExecutionProviderPref::DirectML),
            ExecutionProviderPref::CpuOnly
        );

        // Memory pressure bands relative to Tier A 450 MB cap
        let elev_snap = DevicePowerSnapshot {
            process_rss_bytes: Some(360 * 1024 * 1024), // 80% of 450 MB Tier A budget
            ..DevicePowerSnapshot::default()
        };
        let dec_elev =
            evaluate_power_thermal_policy(&elev_snap, DeviceTier::LowResourceMobile, 8, None);
        assert_eq!(dec_elev.memory_pressure, MemoryPressureLevel::Elevated);
        assert_eq!(dec_elev.max_workers, 1);
        assert_eq!(dec_elev.recommended_tile_cache_pct, 25);
        assert_eq!(dec_elev.recommended_ort_intra_threads, 1);
        assert!(!dec_elev.should_pause_for_memory_pressure);

        let crit_mem_snap = DevicePowerSnapshot {
            process_rss_bytes: Some(425 * 1024 * 1024), // 94.4% of 450 MB Tier A budget
            ..DevicePowerSnapshot::default()
        };
        let dec_crit_mem =
            evaluate_power_thermal_policy(&crit_mem_snap, DeviceTier::LowResourceMobile, 8, None);
        assert_eq!(dec_crit_mem.memory_pressure, MemoryPressureLevel::Critical);
        assert!(dec_crit_mem.should_pause_for_memory_pressure);
        assert_eq!(dec_crit_mem.max_workers, 1);
        assert_eq!(dec_crit_mem.recommended_tile_cache_pct, 0);
    }

    #[test]
    fn sysfs_parser_extracts_battery_ac_status_and_max_thermal_celsius() {
        let snap = parse_sysfs_power_and_thermal(
            &[("0\n", "", ""), ("", "Discharging\n", "14\n")],
            &[52_000, 84_500, 61_000],
        );
        assert_eq!(snap.battery.on_ac_power, Some(false));
        assert_eq!(snap.battery.charge_percent, Some(14));
        assert!(snap.battery.is_low_or_power_saver());
        assert_eq!(snap.max_temp_celsius, Some(84.5));
        assert_eq!(snap.thermal_state, ThermalState::Serious);
        assert!(snap.battery.os_probe_verified);
        assert_eq!(
            parse_proc_status_vm_rss_bytes("Name:\tdocintel\nVmRSS:\t  51200 kB\n"),
            Some(51_200 * 1024)
        );
    }

    #[test]
    fn host_power_probe_executes_without_panicking() {
        let snap = probe_device_power_snapshot();
        #[cfg(target_os = "windows")]
        assert!(snap.battery.os_probe_verified);
        let _policy =
            evaluate_power_thermal_policy(&snap, DeviceTier::StandardMobileOrLaptop, 4, None);
    }
}

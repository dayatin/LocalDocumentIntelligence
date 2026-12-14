//! Cross-platform battery/power probing, thermal throttling policy evaluation,
//! and simulated thermal-stress monitor abstractions (`REQ-PERF-004`, `0.2.4` Section 4.2).
//!
//! Zero network dependencies.

use std::sync::Mutex;
use std::time::Duration;

use docintel_ai::ModelTierPref;
use docintel_types::DeviceTier;

/// Default inter-page cooldown (`50 ms`) applied during `Serious` thermal or low-battery throttling (`0.2.4`).
pub const SERIOUS_THERMAL_COOLDOWN_MS: u64 = 50;

/// Mild inter-page cooldown (`15 ms`) applied during `Fair` thermal elevation.
pub const FAIR_THERMAL_COOLDOWN_MS: u64 = 15;

/// Low-battery charge percentage threshold (`< 20%` unplugged) triggering conservative throttling (`0.2.4`).
pub const LOW_BATTERY_THRESHOLD_PCT: u8 = 20;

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

/// Instantaneous battery + thermal telemetry consumed by the scheduler & EP planner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DevicePowerSnapshot {
    /// Classified thermal severity level.
    pub thermal_state: ThermalState,
    /// Highest reported board/CPU thermal sensor temperature in degrees Celsius, if exposed by OS.
    pub max_temp_celsius: Option<f32>,
    /// Battery charge & AC line telemetry.
    pub battery: BatteryStatus,
}

impl Default for DevicePowerSnapshot {
    fn default() -> Self {
        Self {
            thermal_state: ThermalState::Nominal,
            max_temp_celsius: None,
            battery: BatteryStatus::default(),
        }
    }
}

/// Computed execution constraints enforcing `docs/architecture/0.2.4` Section 4.2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThrottlePolicyDecision {
    /// Effective evaluated thermal level.
    pub thermal_state: ThermalState,
    /// Bounded worker ceiling (`>= 1`).
    pub max_workers: usize,
    /// Recommended inter-page cooldown in batch workloads.
    pub inter_page_cooldown: Duration,
    /// When `true` (`Critical` thermal state), checkpoint completed pages and pause background work cleanly.
    pub should_pause_for_critical_thermal: bool,
    /// Model tier recommendation (`Tiny` forced when thermally `Serious`/`Critical` or low battery).
    pub preferred_model_tier: ModelTierPref,
    /// Recommended hardware EP power preference.
    pub ep_power_mode: EpPowerMode,
    /// Non-sensitive human-readable policy explanation for structured logs/diagnostics.
    pub reason: String,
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

/// Evaluates battery and thermal constraints into concrete worker, cooldown, model-tier, and
/// checkpoint-pause decisions (`REQ-PERF-004`, `0.2.4` Section 4.2).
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
    let low_battery = snapshot.battery.is_low_or_power_saver();
    let tier_workers = tier.max_page_workers(logical_cores).max(1) as usize;
    let resolved_nominal_tier =
        user_model_pref.unwrap_or_else(|| default_model_tier_for_device(tier));

    match effective_thermal {
        ThermalState::Critical => ThrottlePolicyDecision {
            thermal_state: ThermalState::Critical,
            max_workers: 1,
            inter_page_cooldown: Duration::from_millis(SERIOUS_THERMAL_COOLDOWN_MS),
            should_pause_for_critical_thermal: true,
            preferred_model_tier: ModelTierPref::Tiny,
            ep_power_mode: EpPowerMode::MinimumPower,
            reason: "thermal state critical: pausing background batch cleanly at SQLite checkpoint"
                .to_owned(),
        },
        ThermalState::Serious => ThrottlePolicyDecision {
            thermal_state: ThermalState::Serious,
            max_workers: 1,
            inter_page_cooldown: Duration::from_millis(SERIOUS_THERMAL_COOLDOWN_MS),
            should_pause_for_critical_thermal: false,
            preferred_model_tier: ModelTierPref::Tiny,
            ep_power_mode: EpPowerMode::MinimumPower,
            reason: "thermal state serious: capping workers=1, cooldown=50ms, tiny model tier"
                .to_owned(),
        },
        _ if low_battery => ThrottlePolicyDecision {
            thermal_state: effective_thermal,
            max_workers: 1,
            inter_page_cooldown: Duration::from_millis(SERIOUS_THERMAL_COOLDOWN_MS),
            should_pause_for_critical_thermal: false,
            preferred_model_tier: ModelTierPref::Tiny,
            ep_power_mode: EpPowerMode::MinimumPower,
            reason: "low battery (<20% unplugged) or battery saver active: capping workers=1, cooldown=50ms, tiny model tier".to_owned(),
        },
        ThermalState::Fair => ThrottlePolicyDecision {
            thermal_state: ThermalState::Fair,
            max_workers: tier_workers.clamp(1, 2),
            inter_page_cooldown: Duration::from_millis(FAIR_THERMAL_COOLDOWN_MS),
            should_pause_for_critical_thermal: false,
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
            reason: "thermal state fair: soft concurrency cap <=2 and 15ms inter-page pacing"
                .to_owned(),
        },
        ThermalState::Nominal => ThrottlePolicyDecision {
            thermal_state: ThermalState::Nominal,
            max_workers: tier_workers,
            inter_page_cooldown: Duration::ZERO,
            should_pause_for_critical_thermal: false,
            preferred_model_tier: resolved_nominal_tier,
            ep_power_mode: if tier == DeviceTier::HighSpecDesktop
                && !matches!(snapshot.battery.on_ac_power, Some(false))
            {
                EpPowerMode::HighPerformance
            } else {
                EpPowerMode::Balanced
            },
            reason: "thermal and battery nominal: full tier concurrency".to_owned(),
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
        return DevicePowerSnapshot::default();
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
    parse_sysfs_power_and_thermal(&supply_refs, &temps_mc)
}

/// Safe neutral power probe fallback on Apple targets (actual runtime notifications delivered by platform channel).
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
pub fn probe_device_power_snapshot() -> DevicePowerSnapshot {
    DevicePowerSnapshot::default()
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

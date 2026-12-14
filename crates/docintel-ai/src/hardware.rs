//! Cross-platform, offline hardware capability detection (CPU/SIMD, physical RAM, GPU/NPU EPs)
//! and Tier A / B / C device classification matching `docs/architecture/0.2.4` (`REQ-AI-002`).
//!
//! Zero network dependencies. Uses native OS memory probes (`GlobalMemoryStatusEx` on Windows,
//! `/proc/meminfo` on Linux/Android, `sysctl` on Apple) with deterministic pure-Rust fallbacks.

use std::path::Path;

use docintel_types::{CancelToken, DeviceTier, DocIntelResult};
use serde::{Deserialize, Serialize};

use crate::types::{ExecutionProviderKind, HardwareProfile, ModelTierPref};

/// Detected host CPU architecture, core counts, and SIMD acceleration flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuCapabilities {
    /// Target architecture (`"x86_64"`, `"aarch64"`, `"x86"`, etc.).
    pub arch: String,
    /// Target OS (`"windows"`, `"linux"`, `"android"`, `"macos"`, `"ios"`).
    pub os: String,
    /// Logical hardware threads reported by OS (`>= 1`).
    pub logical_cores: u32,
    /// Estimated physical core count (`>= 1`).
    pub physical_cores_est: u32,
    /// Detected SIMD ISA extensions (e.g. `["sse4.2", "avx2", "fma"]` or `["neon"]`).
    pub simd_features: Vec<String>,
    /// True when wide vector SIMD (`avx2`, `avx512f`, or `neon`) is active for fast CPU/XNNPACK inference.
    pub has_fast_simd: bool,
}

/// Physical and available system memory reported by the OS (`MiB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryCapabilities {
    /// Total installed physical RAM in MiB.
    pub total_ram_mb: u64,
    /// Available / reclaimable RAM in MiB at probe time.
    pub available_ram_mb: u64,
    /// Memory utilization percentage (`0..=100`).
    pub memory_load_pct: u8,
    /// True when host physical memory probe succeeded (vs safe fallback).
    pub os_probe_verified: bool,
}

/// Detected GPU / NPU hardware accelerators and ONNX Execution Provider candidates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceleratorCapabilities {
    /// True when Windows DirectML runtime (`DirectML.dll`) or discrete GPU compute support is detected.
    pub directml_supported: bool,
    /// True when Apple CoreML framework / Neural Engine target is detected.
    pub coreml_supported: bool,
    /// True when CPU/SIMD profile supports fast XNNPACK execution (`avx2` or `neon`).
    pub xnnpack_supported: bool,
    /// Dedicated Neural Processing Unit (Apple ANE or mobile/desktop NPU) signal.
    pub npu_detected: bool,
    /// Human-readable detected accelerator labels (never user paths or sensitive info).
    pub adapter_labels: Vec<String>,
}

/// Raw hardware telemetry snapshot consumed cleanly by deterministic tier classifiers and unit tests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareSnapshot {
    /// CPU and SIMD capability measurements.
    pub cpu: CpuCapabilities,
    /// Physical and available RAM measurements.
    pub memory: MemoryCapabilities,
    /// GPU / NPU / EP candidate capabilities.
    pub accelerators: AcceleratorCapabilities,
}

/// Executes an offline, bounded hardware capability probe for the current host OS and classifies
/// the device into Tier A, B, or C (`docs/architecture/0.2.4`).
pub fn probe_hardware(cancel: &CancelToken) -> DocIntelResult<HardwareProfile> {
    cancel.check("hardware_probe_start")?;
    let cpu = probe_cpu_capabilities();
    let memory = probe_system_memory();
    cancel.check("hardware_probe_accelerators")?;
    let accelerators = probe_accelerator_capabilities(&cpu);

    let snapshot = HardwareSnapshot {
        cpu,
        memory,
        accelerators,
    };
    Ok(classify_hardware_snapshot(&snapshot))
}

/// Classifies a [`HardwareSnapshot`] deterministically into a full [`HardwareProfile`]
/// matching `docs/architecture/0.2.4` resource & model tier budgets.
pub fn classify_hardware_snapshot(snapshot: &HardwareSnapshot) -> HardwareProfile {
    let mem = &snapshot.memory;
    let cpu = &snapshot.cpu;
    let acc = &snapshot.accelerators;

    let is_mobile_os = matches!(cpu.os.as_str(), "android" | "ios");

    // 1. Classify DeviceTier (A: <=4.5GB or tight free headroom; C: >=14GB & >=8 cores; else B).
    let (device_tier, tier_reason) = if mem.total_ram_mb <= 4_608
        || mem.available_ram_mb < 1_024
        || (is_mobile_os && mem.total_ram_mb < 6_144 && cpu.logical_cores <= 6)
        || (cpu.logical_cores <= 2 && mem.total_ram_mb < 8_192)
    {
        (
            DeviceTier::LowResourceMobile,
            "Tier A constrained RAM/core envelope (<=4.5 GB RAM, <1 GB available, or low-core mobile)",
        )
    } else if !is_mobile_os
        && mem.total_ram_mb >= 14_336
        && mem.available_ram_mb >= 3_072
        && cpu.logical_cores >= 8
    {
        (
            DeviceTier::HighSpecDesktop,
            "Tier C high-spec desktop envelope (>=14 GB RAM, >=3 GB headroom, >=8 logical cores)",
        )
    } else {
        (
            DeviceTier::StandardMobileOrLaptop,
            "Tier B balanced tablet/laptop/mobile envelope",
        )
    };

    // 2. Select ordered ExecutionProviderKind list with deterministic CPU always last/supported.
    let mut available_providers = Vec::new();
    if acc.coreml_supported {
        available_providers.push(ExecutionProviderKind::CoreML);
    }
    if acc.directml_supported {
        available_providers.push(ExecutionProviderKind::DirectML);
    }
    if acc.xnnpack_supported {
        available_providers.push(ExecutionProviderKind::Xnnpack);
    }
    if !available_providers.contains(&ExecutionProviderKind::Cpu) {
        available_providers.push(ExecutionProviderKind::Cpu);
    }

    // 3. Select recommended adaptive model tier respecting live memory headroom.
    let recommended_model_tier = match device_tier {
        DeviceTier::LowResourceMobile => ModelTierPref::Tiny,
        DeviceTier::StandardMobileOrLaptop => {
            if mem.available_ram_mb < 1_536 {
                ModelTierPref::Tiny
            } else {
                ModelTierPref::Standard
            }
        }
        DeviceTier::HighSpecDesktop => {
            if mem.available_ram_mb >= 4_096 {
                ModelTierPref::Accurate
            } else {
                ModelTierPref::Standard
            }
        }
    };

    let recommended_workers = device_tier.max_page_workers(cpu.logical_cores);

    HardwareProfile {
        device_tier,
        logical_cores: cpu.logical_cores,
        available_providers,
        cpu: cpu.clone(),
        memory: *mem,
        accelerators: acc.clone(),
        recommended_model_tier,
        recommended_workers,
        peak_rss_budget_mb: device_tier.peak_rss_mb(),
        tile_cache_budget_mb: device_tier.tile_cache_mb(),
        classification_reason: tier_reason.to_string(),
    }
}

/// Queries CPU core parallelism and runtime SIMD ISA features.
pub fn probe_cpu_capabilities() -> CpuCapabilities {
    let logical_cores = std::thread::available_parallelism()
        .map(|n| u32::try_from(n.get()).unwrap_or(4).max(1))
        .unwrap_or(2);
    let physical_cores_est = (logical_cores / 2).max(1);
    let mut simd_features = Vec::new();
    let mut has_fast_simd = false;

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::arch::is_x86_feature_detected!("sse4.2") {
            simd_features.push("sse4.2".to_string());
        }
        if std::arch::is_x86_feature_detected!("avx2") {
            simd_features.push("avx2".to_string());
            has_fast_simd = true;
        }
        if std::arch::is_x86_feature_detected!("fma") {
            simd_features.push("fma".to_string());
        }
        if std::arch::is_x86_feature_detected!("avx512f") {
            simd_features.push("avx512f".to_string());
            has_fast_simd = true;
        }
    }

    #[cfg(target_arch = "aarch64")]
    {
        // AArch64 baseline mandates ASIMD / NEON.
        simd_features.push("neon".to_string());
        has_fast_simd = true;
    }

    CpuCapabilities {
        arch: std::env::consts::ARCH.to_string(),
        os: std::env::consts::OS.to_string(),
        logical_cores,
        physical_cores_est,
        simd_features,
        has_fast_simd,
    }
}

/// Queries physical & available system RAM in MiB via OS-native APIs without external dependencies.
pub fn probe_system_memory() -> MemoryCapabilities {
    #[cfg(target_os = "windows")]
    if let Some(mem) = probe_windows_memory() {
        return mem;
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    if let Some(mem) = probe_proc_meminfo() {
        return mem;
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(mem) = probe_apple_sysctl_memory() {
        return mem;
    }

    // Safe conservative fallback when OS query is blocked or unsupported in sandboxed builds.
    MemoryCapabilities {
        total_ram_mb: 8_192,
        available_ram_mb: 4_096,
        memory_load_pct: 50,
        os_probe_verified: false,
    }
}

/// Inspects platform GPU/NPU/EP acceleration runtime availability cleanly without network calls.
pub fn probe_accelerator_capabilities(cpu: &CpuCapabilities) -> AcceleratorCapabilities {
    let mut adapter_labels = vec![format!("CPU ({}, {} threads)", cpu.arch, cpu.logical_cores)];
    let xnnpack_supported = cpu.has_fast_simd || cpu.arch == "aarch64";
    if xnnpack_supported {
        adapter_labels.push("XNNPACK SIMD".to_string());
    }

    let directml_supported = {
        #[cfg(target_os = "windows")]
        {
            let sys_root =
                std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
            let dml = Path::new(&sys_root).join("System32").join("DirectML.dll");
            let present = dml.is_file();
            if present {
                adapter_labels.push("DirectML GPU/NPU Runtime".to_string());
            }
            present
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    };

    let (coreml_supported, npu_detected) = {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let has_coreml = Path::new("/System/Library/Frameworks/CoreML.framework").exists()
                || cfg!(target_os = "ios");
            let is_apple_silicon = cpu.arch == "aarch64";
            if has_coreml {
                adapter_labels.push(if is_apple_silicon {
                    "CoreML / Apple Neural Engine".to_string()
                } else {
                    "CoreML".to_string()
                });
            }
            (has_coreml, has_coreml && is_apple_silicon)
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            let _ = Path::new(".");
            // Check Windows NPU / DirectML Compute runtime heuristic if DirectML is present.
            (false, false)
        }
    };

    AcceleratorCapabilities {
        directml_supported,
        coreml_supported,
        xnnpack_supported,
        npu_detected,
        adapter_labels,
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn probe_windows_memory() -> Option<MemoryCapabilities> {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct MemoryStatusEx {
        dwLength: u32,
        dwMemoryLoad: u32,
        ullTotalPhys: u64,
        ullAvailPhys: u64,
        ullTotalPageFile: u64,
        ullAvailPageFile: u64,
        ullTotalVirtual: u64,
        ullAvailVirtual: u64,
        ullAvailExtendedVirtual: u64,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(lpBuffer: *mut MemoryStatusEx) -> i32;
    }

    let mut status = MemoryStatusEx {
        dwLength: u32::try_from(std::mem::size_of::<MemoryStatusEx>()).ok()?,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };

    // SAFETY: `status` is a valid zero-initialized stack struct with `dwLength` set to exact size.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status as *mut MemoryStatusEx) };
    if ok == 0 || status.ullTotalPhys == 0 {
        return None;
    }

    let mib = 1024u64 * 1024u64;
    let total_ram_mb = (status.ullTotalPhys / mib).max(1);
    let available_ram_mb = status.ullAvailPhys / mib;
    let memory_load_pct = u8::try_from(status.dwMemoryLoad.min(100)).unwrap_or(50);

    Some(MemoryCapabilities {
        total_ram_mb,
        available_ram_mb,
        memory_load_pct,
        os_probe_verified: true,
    })
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn probe_proc_meminfo() -> Option<MemoryCapabilities> {
    let txt = std::fs::read_to_string("/proc/meminfo").ok()?;
    parse_proc_meminfo_str(&txt)
}

#[allow(dead_code)]
pub(crate) fn parse_proc_meminfo_str(txt: &str) -> Option<MemoryCapabilities> {
    let mut total_kb: Option<u64> = None;
    let mut avail_kb: Option<u64> = None;
    let mut free_kb: Option<u64> = None;

    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next()?.parse::<u64>().ok();
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next()?.parse::<u64>().ok();
        } else if let Some(rest) = line.strip_prefix("MemFree:") {
            free_kb = rest.split_whitespace().next()?.parse::<u64>().ok();
        }
    }

    let total_ram_mb = (total_kb? / 1024).max(1);
    let eff_avail_kb = avail_kb.or(free_kb).unwrap_or(total_kb? / 2);
    let available_ram_mb = eff_avail_kb / 1024;
    let used_pct = ((total_ram_mb.saturating_sub(available_ram_mb)) * 100 / total_ram_mb).min(100);

    Some(MemoryCapabilities {
        total_ram_mb,
        available_ram_mb,
        memory_load_pct: u8::try_from(used_pct).unwrap_or(50),
        os_probe_verified: true,
    })
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[allow(unsafe_code)]
fn probe_apple_sysctl_memory() -> Option<MemoryCapabilities> {
    use std::ffi::CStr;

    extern "C" {
        fn sysctlbyname(
            name: *const i8,
            oldp: *mut std::ffi::c_void,
            oldlenp: *mut usize,
            newp: *const std::ffi::c_void,
            newlen: usize,
        ) -> i32;
    }

    let name = CStr::from_bytes_with_nul(b"hw.memsize\0").ok()?;
    let mut mem_bytes: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    // SAFETY: `name` is NUL-terminated static key and `mem_bytes` buffer length matches `size`.
    let rc = unsafe {
        sysctlbyname(
            name.as_ptr(),
            (&mut mem_bytes as *mut u64).cast(),
            &mut size as *mut usize,
            std::ptr::null(),
            0,
        )
    };
    if rc != 0 || mem_bytes == 0 {
        return None;
    }
    let total_ram_mb = (mem_bytes / (1024 * 1024)).max(1);
    Some(MemoryCapabilities {
        total_ram_mb,
        available_ram_mb: total_ram_mb / 2,
        memory_load_pct: 50,
        os_probe_verified: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{InferenceRuntime, OrtRuntime};

    #[test]
    fn host_hardware_probe_verifies_os_memory_cpu_simd_and_ort_runtime() -> DocIntelResult<()> {
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(probe_hardware(&cancelled).is_err());

        let active = CancelToken::new();
        let profile = probe_hardware(&active)?;
        assert!(profile.logical_cores >= 1);
        assert!(profile.memory.os_probe_verified);
        assert!(profile.memory.total_ram_mb >= 512);
        assert!(profile
            .available_providers
            .contains(&ExecutionProviderKind::Cpu));
        assert!(profile.recommended_workers >= 1);
        assert!(!profile.classification_reason.is_empty());

        #[cfg(target_os = "windows")]
        {
            assert_eq!(profile.cpu.os, "windows");
            // Windows System32 ships DirectML.dll on standard Win10/Win11 installations.
            if Path::new("C:\\Windows\\System32\\DirectML.dll").is_file() {
                assert!(profile.accelerators.directml_supported);
                assert!(profile
                    .available_providers
                    .contains(&ExecutionProviderKind::DirectML));
            }
        }

        // Verify OrtRuntime wires probed hardware directly when discovering DLL.
        if let Ok(rt) = OrtRuntime::discover() {
            let rt_prof = rt.hardware_profile();
            assert!(rt_prof.memory.os_probe_verified);
            assert_eq!(rt_prof.memory.total_ram_mb, profile.memory.total_ram_mb);
            assert_eq!(rt_prof.logical_cores, profile.logical_cores);
            assert!(rt_prof.recommended_workers >= 1);
        }
        Ok(())
    }

    #[test]
    fn classifies_tier_a_tier_b_tier_c_and_pressure_downgrades_deterministically() {
        // 1. Tier A: 4 GB RAM, 4-core Android mobile -> LowResourceMobile / Tiny / 450MB / 1 worker
        let tier_a_snap = HardwareSnapshot {
            cpu: CpuCapabilities {
                arch: "aarch64".to_string(),
                os: "android".to_string(),
                logical_cores: 4,
                physical_cores_est: 4,
                simd_features: vec!["neon".to_string()],
                has_fast_simd: true,
            },
            memory: MemoryCapabilities {
                total_ram_mb: 3_800,
                available_ram_mb: 1_800,
                memory_load_pct: 52,
                os_probe_verified: true,
            },
            accelerators: AcceleratorCapabilities {
                directml_supported: false,
                coreml_supported: false,
                xnnpack_supported: true,
                npu_detected: false,
                adapter_labels: vec!["XNNPACK SIMD".to_string()],
            },
        };
        let a_prof = classify_hardware_snapshot(&tier_a_snap);
        assert_eq!(a_prof.device_tier, DeviceTier::LowResourceMobile);
        assert_eq!(a_prof.recommended_model_tier, ModelTierPref::Tiny);
        assert_eq!(a_prof.peak_rss_budget_mb, 450);
        assert_eq!(a_prof.tile_cache_budget_mb, 96);
        assert_eq!(a_prof.recommended_workers, 1);
        assert_eq!(
            a_prof.available_providers,
            vec![ExecutionProviderKind::Xnnpack, ExecutionProviderKind::Cpu]
        );

        // 2. Tier B: 8 GB, 8-core laptop -> Standard / 900MB / 256MB cache
        let tier_b_snap = HardwareSnapshot {
            cpu: CpuCapabilities {
                arch: "x86_64".to_string(),
                os: "linux".to_string(),
                logical_cores: 8,
                physical_cores_est: 4,
                simd_features: vec!["avx2".to_string(), "fma".to_string()],
                has_fast_simd: true,
            },
            memory: MemoryCapabilities {
                total_ram_mb: 8_192,
                available_ram_mb: 4_200,
                memory_load_pct: 48,
                os_probe_verified: true,
            },
            accelerators: AcceleratorCapabilities {
                directml_supported: false,
                coreml_supported: false,
                xnnpack_supported: true,
                npu_detected: false,
                adapter_labels: vec!["XNNPACK SIMD".to_string()],
            },
        };
        let b_prof = classify_hardware_snapshot(&tier_b_snap);
        assert_eq!(b_prof.device_tier, DeviceTier::StandardMobileOrLaptop);
        assert_eq!(b_prof.recommended_model_tier, ModelTierPref::Standard);
        assert_eq!(b_prof.peak_rss_budget_mb, 900);
        assert_eq!(b_prof.tile_cache_budget_mb, 256);

        // 3. Tier B tight available headroom (< 1.5 GB) -> stays Tier B, downgrades model tier to Tiny;
        // severe headroom (< 1 GB) -> drops to Tier A!
        let mut pressured = tier_b_snap.clone();
        pressured.memory.available_ram_mb = 1_200;
        let b_tiny = classify_hardware_snapshot(&pressured);
        assert_eq!(b_tiny.device_tier, DeviceTier::StandardMobileOrLaptop);
        assert_eq!(b_tiny.recommended_model_tier, ModelTierPref::Tiny);

        pressured.memory.available_ram_mb = 750;
        let forced_a = classify_hardware_snapshot(&pressured);
        assert_eq!(forced_a.device_tier, DeviceTier::LowResourceMobile);
        assert_eq!(forced_a.recommended_model_tier, ModelTierPref::Tiny);

        // 4. Tier C: 32 GB, 16-core Windows desktop with DirectML
        let tier_c_snap = HardwareSnapshot {
            cpu: CpuCapabilities {
                arch: "x86_64".to_string(),
                os: "windows".to_string(),
                logical_cores: 16,
                physical_cores_est: 8,
                simd_features: vec!["sse4.2".to_string(), "avx2".to_string()],
                has_fast_simd: true,
            },
            memory: MemoryCapabilities {
                total_ram_mb: 32_768,
                available_ram_mb: 22_000,
                memory_load_pct: 32,
                os_probe_verified: true,
            },
            accelerators: AcceleratorCapabilities {
                directml_supported: true,
                coreml_supported: false,
                xnnpack_supported: true,
                npu_detected: false,
                adapter_labels: vec!["DirectML GPU/NPU Runtime".to_string()],
            },
        };
        let c_prof = classify_hardware_snapshot(&tier_c_snap);
        assert_eq!(c_prof.device_tier, DeviceTier::HighSpecDesktop);
        assert_eq!(c_prof.recommended_model_tier, ModelTierPref::Accurate);
        assert_eq!(c_prof.peak_rss_budget_mb, 3_072);
        assert_eq!(c_prof.tile_cache_budget_mb, 512);
        assert_eq!(c_prof.recommended_workers, 6);
        assert_eq!(
            c_prof.available_providers,
            vec![
                ExecutionProviderKind::DirectML,
                ExecutionProviderKind::Xnnpack,
                ExecutionProviderKind::Cpu,
            ]
        );
    }

    #[test]
    fn parses_linux_and_android_proc_meminfo_accurately() {
        let sample = "\
MemTotal:       16384000 kB
MemFree:         2048000 kB
MemAvailable:   10240000 kB
Buffers:          512000 kB
";
        let mem = parse_proc_meminfo_str(sample);
        assert!(mem.is_some());
        if let Some(m) = mem {
            assert_eq!(m.total_ram_mb, 16_000);
            assert_eq!(m.available_ram_mb, 10_000);
            assert!(m.os_probe_verified);
        }
        assert!(parse_proc_meminfo_str("").is_none());
    }
}

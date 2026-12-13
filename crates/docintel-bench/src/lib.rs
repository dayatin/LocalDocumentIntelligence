//! Development-only benchmark harness for `docintel-*` crates (`PERFORMANCE.md`).
//!
//! Concrete `criterion` benchmarks are added alongside Stages 1.3–8.1 implementations.

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-bench`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: false,
    }
}

/// Returns metadata for the core crate targeted by this benchmark harness.
pub const fn target_core_info() -> SubsystemInfo {
    docintel_core::subsystem_info()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bench_harness_tracks_offline_core() {
        assert!(!subsystem_info().network_permitted);
        assert!(!target_core_info().network_permitted);
    }
}

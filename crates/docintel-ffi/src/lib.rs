//! Panic-safe `flutter_rust_bridge` v2 FFI layer exposing `docintel-core` and `docintel-models` to Flutter (`ADR-002`).

mod ai_bridge;
pub mod api;
pub mod guard;
mod ocr_bridge;
mod reconstruct_bridge;

#[allow(
    clippy::all,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    unsafe_code
)]
mod frb_generated;

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-ffi`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: false,
    }
}

/// Returns metadata for the FFI layer, offline core, and isolated model updater.
pub const fn runtime_topology() -> [SubsystemInfo; 3] {
    [
        subsystem_info(),
        docintel_core::subsystem_info(),
        docintel_models::subsystem_info(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_topology_isolates_network_to_models_only() {
        let topology = runtime_topology();
        assert_eq!(topology[0].name, "docintel-ffi");
        assert!(!topology[0].network_permitted);
        assert_eq!(topology[1].name, "docintel-core");
        assert!(!topology[1].network_permitted);
        assert_eq!(topology[2].name, "docintel-models");
        assert!(topology[2].network_permitted);
    }
}

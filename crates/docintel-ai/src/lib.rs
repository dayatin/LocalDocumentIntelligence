//! Local ONNX Runtime (`ort`) wrapper, hardware capability probing, and dynamic EP routing (`ADR-006`).
//!
//! Zero network dependencies permitted. Full implementation scheduled in Stage `6`.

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

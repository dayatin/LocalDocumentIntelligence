//! Canonical shared types for the Local-First Cross-Platform Document Intelligence Platform.
//!
//! This crate has zero I/O and zero network dependencies. Full domain models,
//! `ResourceLimits`, `DocIntelError`, and `CancelToken` are implemented in Subphase `1.3.1`.

/// Compile-time metadata describing a workspace subsystem crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubsystemInfo {
    /// Cargo crate name.
    pub name: &'static str,
    /// Workspace package version.
    pub version: &'static str,
    /// Whether this crate is permitted opt-in network dependencies (`true` ONLY for `docintel-models`).
    pub network_permitted: bool,
}

/// Returns metadata for `docintel-types`.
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
    fn types_subsystem_is_offline_and_versioned() {
        let info = subsystem_info();
        assert_eq!(info.name, "docintel-types");
        assert_eq!(info.version, "0.1.0");
        assert!(!info.network_permitted);
    }
}

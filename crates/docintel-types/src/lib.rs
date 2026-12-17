//! Canonical shared types for the Local-First Cross-Platform Document Intelligence Platform.
//!
//! This crate has zero I/O and zero network dependencies.

pub mod cancel;
pub mod error;
pub mod geometry;
pub mod ir;
pub mod job;
pub mod limits;
pub mod profile;

pub use cancel::CancelToken;
pub use error::{DocIntelError, DocIntelResult};
pub use geometry::{
    Confidence, NormalizedBBox, NormalizedPoint2f, PageGeometryTransform, ProjectiveMatrix3x3,
    Provenance,
};
pub use ir::{
    BlockIr, BlockKind, DocumentId, DocumentIr, DocumentMetadata, PageIndex, PageIr, TableCell,
    TextSpan, CURRENT_IR_SCHEMA_VERSION,
};
pub use job::{JobEvent, JobId};
pub use limits::{DeviceTier, ResourceLimits};
pub use profile::{
    ProcessingAccuracyTier, ProcessingPresetKind, ProcessingProfile, ProfileCompanionFormat,
    ProfileCompressionKind, ProfileEpPreference, ProfileOutputMode, ReconstructionStrategy,
    PRESET_ID_ARCHIVAL_HIGH_ACCURACY, PRESET_ID_CLEAN_DIGITAL_BOOK, PRESET_ID_FAST_SCAN,
};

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
        assert_eq!(info.version, "2.2.7");
        assert!(!info.network_permitted);
    }
}

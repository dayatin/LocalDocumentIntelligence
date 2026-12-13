//! Provenance-aware Document IR builder, pure-Rust DOCX (OOXML) and PDF emitters, and diff validation (`ADR-008`).
//!
//! Zero network dependencies permitted. Full implementation scheduled in Stage `5`.

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-reconstruct`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: false,
    }
}

/// Returns metadata of the upstream PDF engine used during reconstruction.
pub const fn pdf_engine_info() -> SubsystemInfo {
    docintel_pdf::subsystem_info()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconstruct_and_pdf_engine_are_offline() {
        assert!(!subsystem_info().network_permitted);
        assert!(!pdf_engine_info().network_permitted);
    }
}

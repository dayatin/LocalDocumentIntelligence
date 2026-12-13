//! Hybrid PDFium (`pdfium-render`) and pure-Rust (`lopdf`/`pdf-writer`) PDF engine.
//!
//! Zero network dependencies permitted. Full implementation scheduled in Stage `2`.

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-pdf`.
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
    fn pdf_subsystem_is_offline() {
        let info = subsystem_info();
        assert_eq!(info.name, "docintel-pdf");
        assert!(!info.network_permitted);
    }
}

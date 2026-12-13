//! Hybrid PDFium (`pdfium-render`) and pure-Rust (`lopdf`/`pdf-writer`) PDF engine (`ADR-003`).
//!
//! Zero network dependencies permitted.

pub mod corpus;
pub mod engine;
pub mod limits_guard;

pub use engine::{
    PdfEngine, PdfHandle, PdfMetadata, PdfPageSizePt, PdfiumEngine, RenderRequest, RgbaImageBuffer,
};
pub use limits_guard::validate_pdf_bytes;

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

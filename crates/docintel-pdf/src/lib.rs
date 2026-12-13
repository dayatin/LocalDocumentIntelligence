//! Hybrid PDFium (`pdfium-render`) and pure-Rust (`lopdf`/`pdf-writer`) PDF engine (`ADR-003`).
//!
//! Zero network dependencies permitted.

pub mod corpus;
pub mod engine;
pub mod limits_guard;
pub mod metadata;
pub mod tile_cache;
pub mod tiled_renderer;

pub use engine::{
    page_target_size_px, PdfBookmarkEntry, PdfEngine, PdfHandle, PdfMetadata, PdfPageSizePt,
    PdfiumEngine, RenderRequest, RenderTileRequest, RgbaImageBuffer,
};
pub use limits_guard::validate_pdf_bytes;
pub use metadata::{
    apply_metadata_patch_to_bytes, read_metadata_from_bytes, write_pdf_with_metadata_atomic,
    MetadataFieldPatch, PdfMetadataPatch,
};
pub use tile_cache::{TileCache, TileCacheStats, TileKey};
pub use tiled_renderer::{
    PageTileGrid, ProgressiveFrame, ProgressivePass, ProgressiveStage, RenderedTile, TileCoord,
    TileRectPx, TiledPdfRenderer, DEFAULT_TILE_SIZE_PX,
};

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

//! Progressive multi-pass tiled PDF renderer backed by [`PdfiumEngine`] and [`TileCache`].

use std::sync::Arc;

use docintel_types::{
    CancelToken, DeviceTier, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex,
    ResourceLimits,
};

use crate::engine::{
    page_target_size_px, PdfHandle, PdfPageSizePt, PdfiumEngine, RenderTileRequest, RgbaImageBuffer,
};
use crate::tile_cache::{TileCache, TileKey};

/// Default square tile edge size in pixels for progressive viewport rendering.
pub const DEFAULT_TILE_SIZE_PX: u32 = 512;

/// Minimum allowed square tile edge size in pixels.
pub const MIN_TILE_SIZE_PX: u32 = 128;

/// Maximum allowed square tile edge size in pixels.
pub const MAX_TILE_SIZE_PX: u32 = 2048;

/// Coordinates identifying a tile inside a [`PageTileGrid`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileCoord {
    /// Zero-based column index.
    pub col: u32,
    /// Zero-based row index.
    pub row: u32,
}

/// Pixel and normalized bounds of one rendered tile within the scaled page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileRectPx {
    /// Left pixel offset in the scaled page coordinate space.
    pub x: u32,
    /// Top pixel offset in the scaled page coordinate space.
    pub y: u32,
    /// Actual tile pixel width (clamped at right page edge).
    pub width: u32,
    /// Actual tile pixel height (clamped at bottom page edge).
    pub height: u32,
    /// Normalized bounding box (`0.0..=1.0`) on the page.
    pub normalized_bbox: NormalizedBBox,
}

/// Deterministic rectangular partition of a scaled PDF page into tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageTileGrid {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Target DPI for this grid.
    pub dpi: u16,
    /// Nominal square tile edge size in pixels.
    pub tile_size_px: u32,
    /// Full scaled page width in pixels.
    pub full_width_px: u32,
    /// Full scaled page height in pixels.
    pub full_height_px: u32,
    /// Number of tile columns (`>= 1`).
    pub cols: u32,
    /// Number of tile rows (`>= 1`).
    pub rows: u32,
}

impl PageTileGrid {
    /// Computes tile grid geometry for `page_size_pt` at `dpi` and `tile_size_px` under `limits`.
    pub fn compute(
        page_index: PageIndex,
        page_size_pt: PdfPageSizePt,
        dpi: u16,
        tile_size_px: u32,
        limits: &ResourceLimits,
    ) -> DocIntelResult<Self> {
        if !(MIN_TILE_SIZE_PX..=MAX_TILE_SIZE_PX).contains(&tile_size_px) {
            return Err(DocIntelError::invalid_input(
                "INVALID_TILE_SIZE",
                "tile_size_px must be within 128..=2048",
            ));
        }

        let (full_width_px, full_height_px) =
            page_target_size_px(page_size_pt, dpi, None, None, limits)?;
        let cols = full_width_px.div_ceil(tile_size_px).max(1);
        let rows = full_height_px.div_ceil(tile_size_px).max(1);

        Ok(Self {
            page_index,
            dpi,
            tile_size_px,
            full_width_px,
            full_height_px,
            cols,
            rows,
        })
    }

    /// Returns pixel and normalized page geometry for `coord`, or `None` if out of bounds.
    pub fn tile_rect(&self, coord: TileCoord) -> Option<TileRectPx> {
        if coord.col >= self.cols || coord.row >= self.rows {
            return None;
        }
        let x = coord.col.saturating_mul(self.tile_size_px);
        let y = coord.row.saturating_mul(self.tile_size_px);
        if x >= self.full_width_px || y >= self.full_height_px {
            return None;
        }
        let width = self.full_width_px.saturating_sub(x).min(self.tile_size_px);
        let height = self.full_height_px.saturating_sub(y).min(self.tile_size_px);

        let inv_w = 1.0_f64 / f64::from(self.full_width_px);
        let inv_h = 1.0_f64 / f64::from(self.full_height_px);
        let x0 = ((f64::from(x) * inv_w) as f32).clamp(0.0, 1.0);
        let y0 = ((f64::from(y) * inv_h) as f32).clamp(0.0, 1.0);
        let x1 = ((f64::from(x.saturating_add(width)) * inv_w) as f32).clamp(x0, 1.0);
        let y1 = ((f64::from(y.saturating_add(height)) * inv_h) as f32).clamp(y0, 1.0);

        let normalized_bbox = NormalizedBBox::new(x0, y0, x1, y1).unwrap_or(NormalizedBBox {
            x0: 0.0,
            y0: 0.0,
            x1: 1.0,
            y1: 1.0,
        });

        Some(TileRectPx {
            x,
            y,
            width,
            height,
            normalized_bbox,
        })
    }

    /// Lists all tile coordinates in top-to-bottom, left-to-right reading order.
    pub fn all_tiles(&self) -> Vec<TileCoord> {
        let mut out = Vec::with_capacity((self.cols as usize).saturating_mul(self.rows as usize));
        for row in 0..self.rows {
            for col in 0..self.cols {
                out.push(TileCoord { col, row });
            }
        }
        out
    }

    /// Returns only the tiles intersecting a normalized `viewport` rectangle (`0.0..=1.0`).
    pub fn visible_tiles(&self, viewport: NormalizedBBox) -> Vec<TileCoord> {
        let min_x = (f64::from(viewport.x0) * f64::from(self.full_width_px)).floor() as u32;
        let min_y = (f64::from(viewport.y0) * f64::from(self.full_height_px)).floor() as u32;
        let max_x = ((f64::from(viewport.x1) * f64::from(self.full_width_px)).ceil() as u32)
            .clamp(min_x.saturating_add(1), self.full_width_px);
        let max_y = ((f64::from(viewport.y1) * f64::from(self.full_height_px)).ceil() as u32)
            .clamp(min_y.saturating_add(1), self.full_height_px);

        let start_col = (min_x / self.tile_size_px).min(self.cols - 1);
        let end_col = ((max_x.saturating_sub(1)) / self.tile_size_px).min(self.cols - 1);
        let start_row = (min_y / self.tile_size_px).min(self.rows - 1);
        let end_row = ((max_y.saturating_sub(1)) / self.tile_size_px).min(self.rows - 1);

        let mut out = Vec::new();
        for row in start_row..=end_row {
            for col in start_col..=end_col {
                out.push(TileCoord { col, row });
            }
        }
        out
    }
}

/// Progressive two-stage rendering configuration (fast preview DPI -> sharp target DPI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgressivePass {
    /// Coarse low-latency preview DPI (for immediate page paint).
    pub preview_dpi: u16,
    /// Target high-clarity DPI (for crisp zoom viewport or OCR/export).
    pub target_dpi: u16,
    /// Tile edge length in pixels for target tiles.
    pub tile_size_px: u32,
}

impl ProgressivePass {
    /// Default viewport pass (`72` DPI preview -> `150` DPI 512px tiles).
    pub const fn viewport_default() -> Self {
        Self {
            preview_dpi: 72,
            target_dpi: 150,
            tile_size_px: DEFAULT_TILE_SIZE_PX,
        }
    }

    /// High-resolution OCR/inspection pass (`72` DPI preview -> `300` DPI 512px tiles).
    pub const fn high_res_ocr_export() -> Self {
        Self {
            preview_dpi: 72,
            target_dpi: 300,
            tile_size_px: DEFAULT_TILE_SIZE_PX,
        }
    }
}

/// Stage indicator for progressive rendering callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressiveStage {
    /// Fast initial low-DPI preview pass.
    Preview,
    /// Crisp target-DPI tiled pass.
    TargetTiles,
}

/// Single rendered tile paired with its grid placement and cache-hit provenance.
#[derive(Debug, Clone)]
pub struct RenderedTile {
    /// Unique cache key for this tile.
    pub key: TileKey,
    /// Pixel coordinates and normalized page bounds.
    pub rect: TileRectPx,
    /// Tightly packed RGBA8888 bitmap (`rect.width * rect.height * 4`).
    pub bitmap: Arc<RgbaImageBuffer>,
    /// Whether this tile was served directly from [`TileCache`].
    pub cache_hit: bool,
}

/// Output frame emitted per progressive stage in [`TiledPdfRenderer::render_progressive_viewport`].
#[derive(Debug, Clone)]
pub struct ProgressiveFrame {
    /// Current rendering stage (`Preview` or `TargetTiles`).
    pub stage: ProgressiveStage,
    /// DPI rendered in this frame.
    pub dpi: u16,
    /// Tile grid layout for this frame.
    pub grid: PageTileGrid,
    /// Tiles belonging to the requested viewport (or full page).
    pub tiles: Vec<RenderedTile>,
}

/// Cached, resolution-aware progressive tiled PDF renderer (`0.2.4`, `2.1.2`).
#[derive(Clone, Debug)]
pub struct TiledPdfRenderer {
    engine: Arc<PdfiumEngine>,
    cache: Arc<TileCache>,
}

impl TiledPdfRenderer {
    /// Constructs a progressive tiled renderer over `engine` and shared `cache`.
    pub fn new(engine: Arc<PdfiumEngine>, cache: Arc<TileCache>) -> Self {
        Self { engine, cache }
    }

    /// Convenience constructor sizing [`TileCache`] to `tier` memory budgets.
    pub fn for_tier(engine: Arc<PdfiumEngine>, tier: DeviceTier) -> Self {
        Self {
            engine,
            cache: Arc::new(TileCache::for_tier(tier)),
        }
    }

    /// Returns a reference to the underlying bounded LRU [`TileCache`].
    pub fn cache(&self) -> &TileCache {
        &self.cache
    }

    /// Computes the [`PageTileGrid`] for `page_index` inside `handle`.
    pub fn page_grid(
        &self,
        handle: &PdfHandle,
        page_index: PageIndex,
        dpi: u16,
        tile_size_px: u32,
    ) -> DocIntelResult<PageTileGrid> {
        let idx = usize::try_from(page_index.0).map_err(|_| {
            DocIntelError::invalid_input("PAGE_INDEX_OVERFLOW", "page index out of range")
        })?;
        let page_size = *handle.page_sizes_pt().get(idx).ok_or_else(|| {
            DocIntelError::invalid_input("PAGE_INDEX_OUT_OF_RANGE", "requested page does not exist")
        })?;
        PageTileGrid::compute(page_index, page_size, dpi, tile_size_px, handle.limits())
    }

    /// Renders a single tile (or serves it from [`TileCache`] if resident).
    pub fn render_tile_cached(
        &self,
        handle: &PdfHandle,
        grid: &PageTileGrid,
        coord: TileCoord,
        cancel: &CancelToken,
    ) -> DocIntelResult<RenderedTile> {
        cancel.check("tiled_render_tile")?;

        let rect = grid.tile_rect(coord).ok_or_else(|| {
            DocIntelError::invalid_input(
                "TILE_COORD_OUT_OF_RANGE",
                "requested tile coordinate is outside the page grid",
            )
        })?;

        let key = TileKey {
            document_key: handle.document_key(),
            page_index: grid.page_index,
            dpi: grid.dpi,
            col: coord.col,
            row: coord.row,
            tile_size_px: grid.tile_size_px,
        };

        if let Some(cached) = self.cache.get(&key) {
            return Ok(RenderedTile {
                key,
                rect,
                bitmap: cached,
                cache_hit: true,
            });
        }

        let req = RenderTileRequest {
            page_index: grid.page_index,
            dpi: grid.dpi,
            full_width_px: grid.full_width_px,
            full_height_px: grid.full_height_px,
            tile_x: rect.x,
            tile_y: rect.y,
            tile_width: rect.width,
            tile_height: rect.height,
        };
        let rendered = Arc::new(self.engine.render_tile(handle, &req, cancel)?);
        self.cache.insert(key, Arc::clone(&rendered));

        Ok(RenderedTile {
            key,
            rect,
            bitmap: rendered,
            cache_hit: false,
        })
    }

    /// Renders a progressive viewport sequence: fast low-DPI preview followed by crisp target-DPI tiles.
    ///
    /// Checks `cancel` between stages and between individual tiles so zooming/panning/scrolling
    /// can abort stale work deterministically.
    pub fn render_progressive_viewport<F>(
        &self,
        handle: &PdfHandle,
        page_index: PageIndex,
        viewport: Option<NormalizedBBox>,
        pass: ProgressivePass,
        cancel: &CancelToken,
        mut on_stage: F,
    ) -> DocIntelResult<()>
    where
        F: FnMut(ProgressiveFrame) -> DocIntelResult<()>,
    {
        cancel.check("progressive_render")?;
        if pass.preview_dpi > pass.target_dpi || pass.preview_dpi == 0 {
            return Err(DocIntelError::invalid_input(
                "INVALID_PROGRESSIVE_PASS",
                "preview_dpi must be non-zero and <= target_dpi",
            ));
        }

        let preview_tile_size = pass.tile_size_px.clamp(1024, MAX_TILE_SIZE_PX);
        let preview_grid =
            self.page_grid(handle, page_index, pass.preview_dpi, preview_tile_size)?;
        let preview_coords = match viewport {
            Some(vp) => preview_grid.visible_tiles(vp),
            None => preview_grid.all_tiles(),
        };

        let mut preview_tiles = Vec::with_capacity(preview_coords.len());
        for coord in preview_coords {
            cancel.check("progressive_render_preview")?;
            preview_tiles.push(self.render_tile_cached(handle, &preview_grid, coord, cancel)?);
        }

        on_stage(ProgressiveFrame {
            stage: ProgressiveStage::Preview,
            dpi: pass.preview_dpi,
            grid: preview_grid,
            tiles: preview_tiles,
        })?;

        if pass.target_dpi == pass.preview_dpi {
            return Ok(());
        }

        cancel.check("progressive_render_target")?;
        let target_grid = self.page_grid(handle, page_index, pass.target_dpi, pass.tile_size_px)?;
        let target_coords = match viewport {
            Some(vp) => target_grid.visible_tiles(vp),
            None => target_grid.all_tiles(),
        };

        let mut target_tiles = Vec::with_capacity(target_coords.len());
        for coord in target_coords {
            cancel.check("progressive_render_target")?;
            target_tiles.push(self.render_tile_cached(handle, &target_grid, coord, cancel)?);
        }

        on_stage(ProgressiveFrame {
            stage: ProgressiveStage::TargetTiles,
            dpi: pass.target_dpi,
            grid: target_grid,
            tiles: target_tiles,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::corpus::build_clean_multipage_pdf;
    use crate::engine::{PdfEngine, RenderRequest};

    #[test]
    fn page_tile_grid_partitions_and_selects_visible_viewport_tiles() -> DocIntelResult<()> {
        let a4 = PdfPageSizePt {
            width_pt: 595.0,
            height_pt: 842.0,
        };
        let limits = ResourceLimits::mobile_default();

        // A4 @ 150 DPI -> ~1240 x 1754 px -> 3 cols x 4 rows at 512px
        let grid = PageTileGrid::compute(PageIndex(0), a4, 150, 512, &limits)?;
        assert_eq!(grid.full_width_px, 1240);
        assert_eq!(grid.full_height_px, 1754);
        assert_eq!(grid.cols, 3);
        assert_eq!(grid.rows, 4);

        let all = grid.all_tiles();
        assert_eq!(all.len(), 12);

        let total_area: u64 = all
            .iter()
            .filter_map(|coord| grid.tile_rect(*coord))
            .map(|r| u64::from(r.width) * u64::from(r.height))
            .sum();
        assert_eq!(
            total_area,
            u64::from(grid.full_width_px) * u64::from(grid.full_height_px)
        );

        // Top-left quadrant viewport (0..0.4, 0..0.25) -> x:[0..496], y:[0..439] -> strictly (col=0, row=0)
        let top_left = NormalizedBBox::new(0.0, 0.0, 0.4, 0.25)?;
        assert_eq!(
            grid.visible_tiles(top_left),
            vec![TileCoord { col: 0, row: 0 }]
        );

        // Center overlap viewport spanning seam between col 1/2 and row 1/2
        let center = NormalizedBBox::new(0.45, 0.35, 0.85, 0.65)?;
        let vis = grid.visible_tiles(center);
        assert!(vis.contains(&TileCoord { col: 1, row: 1 }));
        assert!(vis.contains(&TileCoord { col: 2, row: 2 }));
        Ok(())
    }

    #[test]
    fn pdfium_tiled_render_stitches_accurately_and_hits_lru_cache() -> DocIntelResult<()> {
        let engine = Arc::new(PdfiumEngine::discover()?);
        let bytes = build_clean_multipage_pdf(2, "Tiled Render Fidelity", "DocIntel");
        let handle = engine.open_bytes(bytes, &ResourceLimits::mobile_default())?;

        let renderer =
            TiledPdfRenderer::for_tier(Arc::clone(&engine), DeviceTier::LowResourceMobile);
        let cancel = CancelToken::new();

        // Full-page reference render at 150 DPI
        let reference =
            engine.render_page(&handle, &RenderRequest::at_dpi(PageIndex(0), 150), &cancel)?;

        // Stitched progressive pass at 150 DPI
        let mut frames = Vec::new();
        renderer.render_progressive_viewport(
            &handle,
            PageIndex(0),
            None,
            ProgressivePass::viewport_default(),
            &cancel,
            |frame| {
                frames.push(frame);
                Ok(())
            },
        )?;

        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].stage, ProgressiveStage::Preview);
        assert_eq!(frames[0].dpi, 72);
        assert_eq!(frames[1].stage, ProgressiveStage::TargetTiles);
        assert_eq!(frames[1].dpi, 150);
        assert!(!frames[1].tiles.iter().all(|t| t.cache_hit));

        let target_frame = &frames[1];
        assert_eq!(target_frame.grid.full_width_px, reference.width);
        assert_eq!(target_frame.grid.full_height_px, reference.height);

        // Stitch tiles into full canvas and verify RGBA parity with full-page render
        let mut stitched = vec![0_u8; reference.pixels_rgba.len()];
        for tile in &target_frame.tiles {
            let tile_w = tile.bitmap.width as usize;
            let tile_h = tile.bitmap.height as usize;
            assert_eq!(tile_w, tile.rect.width as usize);
            assert_eq!(tile_h, tile.rect.height as usize);
            for row in 0..tile_h {
                let dst_y = (tile.rect.y as usize) + row;
                let dst_start = (dst_y * (reference.width as usize) + (tile.rect.x as usize)) * 4;
                let src_start = row * tile_w * 4;
                let row_bytes = tile_w * 4;
                stitched[dst_start..dst_start + row_bytes]
                    .copy_from_slice(&tile.bitmap.pixels_rgba[src_start..src_start + row_bytes]);
            }
        }

        let max_channel_diff = stitched
            .iter()
            .zip(reference.pixels_rgba.iter())
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        assert!(
            max_channel_diff <= 2,
            "stitched tiled RGBA diverged from full-page render by {max_channel_diff} per channel"
        );

        // Second identical pass must achieve 100% cache hits and obey byte cap
        let mut second_pass = Vec::new();
        renderer.render_progressive_viewport(
            &handle,
            PageIndex(0),
            None,
            ProgressivePass::viewport_default(),
            &cancel,
            |frame| {
                second_pass.push(frame);
                Ok(())
            },
        )?;

        assert!(second_pass[0].tiles.iter().all(|t| t.cache_hit));
        assert!(second_pass[1].tiles.iter().all(|t| t.cache_hit));
        let stats = renderer.cache().stats();
        assert!(stats.hits >= u64::try_from(target_frame.tiles.len()).unwrap_or(1));
        assert!(stats.resident_bytes <= stats.max_bytes);
        Ok(())
    }

    #[test]
    fn progressive_renderer_aborts_target_stage_upon_cancellation() -> DocIntelResult<()> {
        let engine = Arc::new(PdfiumEngine::discover()?);
        let bytes = build_clean_multipage_pdf(1, "Cancel Test", "DocIntel");
        let handle = engine.open_bytes(bytes, &ResourceLimits::mobile_default())?;
        let renderer =
            TiledPdfRenderer::for_tier(Arc::clone(&engine), DeviceTier::LowResourceMobile);

        let cancel = CancelToken::new();
        let cancel_clone = cancel.clone();
        let mut saw_preview = false;

        let res = renderer.render_progressive_viewport(
            &handle,
            PageIndex(0),
            None,
            ProgressivePass::high_res_ocr_export(),
            &cancel,
            |frame| {
                if frame.stage == ProgressiveStage::Preview {
                    saw_preview = true;
                    cancel_clone.cancel();
                }
                Ok(())
            },
        );

        assert!(saw_preview);
        assert!(matches!(res, Err(DocIntelError::Cancelled { .. })));
        Ok(())
    }

    #[test]
    fn tiled_render_latency_150_and_300_dpi_meets_tier_budgets() -> DocIntelResult<()> {
        let engine = Arc::new(PdfiumEngine::discover()?);
        let bytes = build_clean_multipage_pdf(1, "Latency Benchmark PDF", "DocIntel");
        let handle = engine.open_bytes(bytes, &ResourceLimits::mobile_default())?;
        let renderer =
            TiledPdfRenderer::for_tier(Arc::clone(&engine), DeviceTier::LowResourceMobile);
        let cancel = CancelToken::new();

        // Warmup PDFium fonts/state once before timing cold vs steady-state tile renders.
        let _ = engine.render_page(&handle, &RenderRequest::at_dpi(PageIndex(0), 72), &cancel)?;

        let t150 = Instant::now();
        let grid_150 = renderer.page_grid(&handle, PageIndex(0), 150, DEFAULT_TILE_SIZE_PX)?;
        for coord in grid_150.all_tiles() {
            let _ = renderer.render_tile_cached(&handle, &grid_150, coord, &cancel)?;
        }
        let elapsed_150_ms = t150.elapsed().as_secs_f64() * 1000.0;

        renderer.cache().clear();
        let t300 = Instant::now();
        let grid_300 = renderer.page_grid(&handle, PageIndex(0), 300, DEFAULT_TILE_SIZE_PX)?;
        for coord in grid_300.all_tiles() {
            let _ = renderer.render_tile_cached(&handle, &grid_300, coord, &cancel)?;
        }
        let elapsed_300_ms = t300.elapsed().as_secs_f64() * 1000.0;

        println!(
            "2.1.2 TILED RENDER LATENCY: 150dpi({} tiles)={:.2}ms, 300dpi({} tiles)={:.2}ms, resident_bytes={}",
            grid_150.all_tiles().len(),
            elapsed_150_ms,
            grid_300.all_tiles().len(),
            elapsed_300_ms,
            renderer.cache().stats().resident_bytes
        );

        // Generous ceiling covering debug-mode test runs against Tier A targets (150ms / 350ms).
        assert!(
            elapsed_150_ms < 500.0,
            "150 DPI tiled pass too slow: {elapsed_150_ms:.2}ms"
        );
        assert!(
            elapsed_300_ms < 1500.0,
            "300 DPI tiled pass too slow: {elapsed_300_ms:.2}ms"
        );
        Ok(())
    }
}

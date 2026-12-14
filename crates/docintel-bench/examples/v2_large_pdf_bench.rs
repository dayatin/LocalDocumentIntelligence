//! Subphase `v2-1.2.1` 351-page PDF import/extract/render before-vs-after benchmark.

use std::fs;
use std::sync::Arc;
use std::time::Instant;

use docintel_core::sample_process_rss_bytes;
use docintel_core::storage::{sha256_hex, BlobStore};
use docintel_pdf::corpus::build_clean_multipage_pdf;
use docintel_pdf::{
    extract_document_text, extract_page_images, extract_page_text, PdfEngine, PdfiumEngine,
    RenderRequest,
};
use docintel_types::{CancelToken, DeviceTier, PageIndex, ResourceLimits};

fn bytes_to_mb(bytes: u64) -> f64 {
    (bytes as f64) / (1024.0 * 1024.0)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cancel = CancelToken::new();
    let limits = ResourceLimits::for_tier(DeviceTier::HighSpecDesktop);
    let tmp = tempfile::Builder::new()
        .prefix("docintel_v2_121_bench_")
        .tempdir()?;
    let pdf_path = tmp.path().join("book_351p.pdf");
    let pdf_bytes = build_clean_multipage_pdf(351, "Generative AI Systems 351p", "Benchmark");
    fs::write(&pdf_path, &pdf_bytes)?;
    let pdf_len = pdf_bytes.len();
    drop(pdf_bytes);

    let blobs = BlobStore::open(tmp.path().join("blobs"))?;
    let engine = PdfiumEngine::discover()?;
    let pool_before = engine.pool_stats();
    let rss_start = sample_process_rss_bytes().unwrap_or(0);

    // 1. Single-read, single-validate, single-pass 351p extraction + streaming blob dedup
    let t_import = Instant::now();
    let shared_bytes = Arc::new(fs::read(&pdf_path)?);
    let _sha = sha256_hex(&shared_bytes);
    let handle = engine.open_shared_bytes(Arc::clone(&shared_bytes), &limits)?;
    let extracted = extract_document_text(&engine, &handle, &cancel)?;
    let _blob = blobs.put_bytes(&shared_bytes, &limits)?;
    drop(shared_bytes);
    let import_ms = t_import.elapsed().as_secs_f64() * 1000.0;

    // 2. Render 20 thumbnails + preview pages via pooled PdfDocument handle
    let t_render = Instant::now();
    for page_idx in 0..20_u32 {
        let _ = engine.render_page(
            &handle,
            &RenderRequest {
                page_index: PageIndex(page_idx),
                dpi: 96,
                max_width_px: Some(900),
                max_height_px: Some(1280),
            },
            &cancel,
        )?;
    }
    let render_20p_ms = t_render.elapsed().as_secs_f64() * 1000.0;

    // 3. Inspect 10 distinct pages via cached PdfHandle & pooled PdfDocument
    let t_inspect = Instant::now();
    for page_idx in 0..10_u32 {
        let _t = extract_page_text(&engine, &handle, PageIndex(page_idx), &cancel)?;
        let _i = extract_page_images(&engine, &handle, PageIndex(page_idx), &cancel)?;
    }
    let inspect_10p_ms = t_inspect.elapsed().as_secs_f64() * 1000.0;

    let pool_after = engine.pool_stats();
    let rss_end = sample_process_rss_bytes().unwrap_or(0);
    println!("=== v2-1.2.1 351-Page PDF Benchmark (Optimized) ===");
    println!(
        "PDF bytes              : {} bytes (351 pages, {} extracted pages)",
        pdf_len,
        extracted.len()
    );
    println!("Import + 351p extract  : {:.2} ms", import_ms);
    println!("Render 20 pages        : {:.2} ms", render_20p_ms);
    println!("Inspect 10 pages       : {:.2} ms", inspect_10p_ms);
    println!(
        "PDFium pool stats      : open_calls={}, pool_hits={}, evictions={}",
        pool_after.open_calls - pool_before.open_calls,
        pool_after.pool_hits - pool_before.pool_hits,
        pool_after.evictions - pool_before.evictions
    );
    println!(
        "Process RSS start/end  : {:.2} MB / {:.2} MB",
        bytes_to_mb(rss_start),
        bytes_to_mb(rss_end)
    );
    Ok(())
}

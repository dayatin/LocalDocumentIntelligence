//! Stage 8.4.1 120-page concurrent processing & Tier A RSS memory-pressure stress benchmark (`REQ-PERF-001`).

use docintel_bench::run_stage8_100plus_page_stress_benchmark;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rep = run_stage8_100plus_page_stress_benchmark(120, 800, 600)?;
    println!("=== Stage 8.4.1 120-Page Concurrent & Tier A RSS Stress Benchmark ===");
    println!("Total pages processed     : {}", rep.total_pages);
    println!(
        "Scheduler pages completed : {} (SQLite checkpointed)",
        rep.scheduled_pages_completed
    );
    println!(
        "Tier A batch restoration  : {}/{} PNG pages in {:.2} ms",
        rep.batch_succeeded, rep.total_pages, rep.batch_restore_ms
    );
    println!(
        "Stage 5 PDF+DOCX emit     : {:.2} ms ({} pages)",
        rep.reconstruct_emit_ms, rep.total_pages
    );
    println!(
        "PDFium 150 DPI tiled render: {:.2} ms (TileCache peak {} B, {} LRU evictions)",
        rep.pdf_render_ms, rep.tile_cache_peak_bytes, rep.tile_cache_evictions
    );
    println!(
        "Process RSS (start/peak/end): {:.2} MB / {:.2} MB / {:.2} MB (Tier A cap: 450.00 MB)",
        rep.rss_baseline_mb, rep.rss_peak_mb, rep.rss_end_mb
    );
    Ok(())
}

//! Stage `8.1.1` multi-threaded page OCR + ONNX session pool + shared cache benchmark.

use docintel_bench::run_stage8_1_1_ocr_pool_benchmark;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 24 A4-proportioned scanned pages (1240x1754 @ 150 DPI equivalent).
    let rep = run_stage8_1_1_ocr_pool_benchmark(24, 1240, 1754)?;
    println!("=== Stage 8.1.1 Multi-Threaded Page OCR & ORT Session Pool Benchmark ===");
    println!(
        "Pages / Size        : {} pages ({}x{} px, host cores={}, pooled_replicas={}/{})",
        rep.pages_count,
        rep.width,
        rep.height,
        rep.logical_cores,
        rep.ort_active_replicas,
        rep.ort_max_replicas,
    );
    println!(
        "Sequential (1 thr)  : {:.2} ms ({:.2} pages/s)",
        rep.seq_elapsed_ms, rep.seq_pages_per_sec
    );
    println!(
        "Parallel (Auto pool): {:.2} ms ({:.2} pages/s) -> {:.2}x speedup",
        rep.par_elapsed_ms, rep.par_pages_per_sec, rep.speedup
    );
    println!(
        "SQLite Cache Warm   : {:.2} ms ({}/{} cache hits)",
        rep.cached_elapsed_ms, rep.cache_hits, rep.pages_count
    );
    println!(
        "ORT Pool Telemetry  : peak_in_flight={}, pool_hits={}, replicas_created={}",
        rep.ort_peak_in_flight, rep.ort_pool_hits, rep.ort_replicas_created
    );
    println!(
        "Process Peak RSS    : {:.2} MB (Tier A cap 450 MB)",
        rep.rss_peak_mb
    );
    Ok(())
}

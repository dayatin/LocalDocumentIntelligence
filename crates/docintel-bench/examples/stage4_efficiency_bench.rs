//! Stage 4.2.1 peak RSS, tile eviction, adaptive EP, and thermal throttling benchmark (`4.2.1`).

use docintel_bench::run_stage4_2_1_efficiency_benchmark;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rep = run_stage4_2_1_efficiency_benchmark()?;
    println!("=== Stage 4.2.1 RSS, Tile Eviction, Adaptive EP & Thermal Benchmark ===");
    println!(
        "TileCache 351p eviction   : {} B -> window {} B -> pressure {} B ({:.3} ms)",
        rep.tile_bytes_before,
        rep.tile_bytes_after_window,
        rep.tile_bytes_after_pressure,
        rep.eviction_elapsed_ms
    );
    println!(
        "Adaptive EP routing       : cached_best={:?}, nominal={:?} ({} threads), throttled={:?} ({:?}, {} thread)",
        rep.cached_best_ep,
        rep.nominal_ep,
        rep.nominal_ort_threads,
        rep.throttled_ep,
        rep.throttled_model_tier,
        rep.throttled_ort_threads
    );
    println!(
        "Serious thermal throttling: max_workers={}, inter_page_cooldown={} ms",
        rep.serious_max_workers, rep.serious_cooldown_ms
    );
    println!("Process Peak RSS          : {:.2} MB", rep.rss_peak_mb);
    Ok(())
}

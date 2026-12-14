//! Runs the 12 MP (`4000x3000`) pure-Rust Stage 3 image restoration benchmark.

use docintel_bench::run_stage3_image_benchmark;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let report = run_stage3_image_benchmark(4000, 3000)?;
    println!(
        "Stage 3 Pure-Rust Benchmark ({}x{} RGB = {:.1} MP):",
        report.width,
        report.height,
        f64::from(report.width * report.height) / 1_000_000.0
    );
    println!("  illumination_ms     = {:.2} ms", report.illumination_ms);
    println!("  tone_color_ms       = {:.2} ms", report.tone_color_ms);
    println!("  sauvola_ms          = {:.2} ms", report.sauvola_ms);
    println!("  sharpen_ms          = {:.2} ms", report.sharpen_ms);
    println!(
        "  lanczos3_upscale_ms = {:.2} ms",
        report.lanczos3_upscale_ms
    );
    Ok(())
}

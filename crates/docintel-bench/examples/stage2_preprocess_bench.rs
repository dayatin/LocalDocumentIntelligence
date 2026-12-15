//! Runs the full Stage 2 preprocessing benchmark (`2.2.2`: orientation, deskew,
//! border/gutter crop, van Herk shadow removal, white-balance & `#FFFFFF` synthesis).

use docintel_bench::run_stage2_preprocess_benchmark;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let report = run_stage2_preprocess_benchmark(1240, 1754)?;
    println!(
        "Stage 2 Preprocessing Benchmark ({}x{} RGB = {:.2} MP, A4 @ 150 DPI):",
        report.width,
        report.height,
        f64::from(report.width * report.height) / 1_000_000.0
    );
    println!("  tilt_input_deg      = {:.2} deg", report.tilt_input_deg);
    println!(
        "  deskew_residual_deg = {:.3} deg",
        report.deskew_residual_deg
    );
    println!("  bg_luma_before      = {:.2}", report.bg_luma_before);
    println!("  bg_luma_after       = {:.2}", report.bg_luma_after);
    println!("  pure_white_ratio    = {:.3}", report.pure_white_ratio);
    println!("  psnr_before_db      = {:.2} dB", report.psnr_before_db);
    println!("  psnr_after_db       = {:.2} dB", report.psnr_after_db);
    println!("  ssim_before         = {:.4}", report.ssim_before);
    println!("  ssim_after          = {:.4}", report.ssim_after);
    println!("  preprocess_ms       = {:.2} ms", report.preprocess_ms);
    println!("  rss_peak_mb         = {:.2} MB", report.rss_peak_mb);
    Ok(())
}

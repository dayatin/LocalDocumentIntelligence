//! Runs end-to-end Stage 8 CPU latency & OS Peak RSS profiling across Stage 2, Stage 3 (12 MP), and Stage 5.

use docintel_bench::run_stage8_rss_and_tier_profile;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rep = run_stage8_rss_and_tier_profile(4000, 3000)?;
    println!("Stage 8 CPU & RSS Profile (Tier A limit = 450.0 MB RSS):");
    println!("  rss_baseline_mb     = {:.2} MB", rep.rss_baseline_mb);
    println!("  rss_peak_mb         = {:.2} MB", rep.rss_peak_mb);
    println!("  pdf_render_150_ms   = {:.2} ms", rep.pdf_render_150_ms);
    println!("  pdf_render_300_ms   = {:.2} ms", rep.pdf_render_300_ms);
    println!(
        "  illumination_ms     = {:.2} ms (12.0 MP)",
        rep.image_12mp.illumination_ms
    );
    println!(
        "  tone_color_ms       = {:.2} ms (12.0 MP)",
        rep.image_12mp.tone_color_ms
    );
    println!(
        "  sauvola_ms          = {:.2} ms (12.0 MP)",
        rep.image_12mp.sauvola_ms
    );
    println!(
        "  sharpen_ms          = {:.2} ms (12.0 MP)",
        rep.image_12mp.sharpen_ms
    );
    println!(
        "  lanczos3_upscale_ms = {:.2} ms (12.0 MP)",
        rep.image_12mp.lanczos3_upscale_ms
    );
    println!(
        "  docx_20p_ms         = {:.2} ms (20 pages)",
        rep.docx_20p_ms
    );
    println!(
        "  pdf_20p_ms          = {:.2} ms (20 pages)",
        rep.pdf_20p_ms
    );
    Ok(())
}

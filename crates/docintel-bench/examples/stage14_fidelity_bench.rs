//! Runs the Stage `14.1.1` Automated Fidelity QA 8-genre corpus benchmark.

use docintel_bench::run_stage14_fidelity_corpus_benchmark;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rep = run_stage14_fidelity_corpus_benchmark()?;
    println!("Stage 14.1.1 Multi-Genre Fidelity Corpus Benchmark (8 Genres):");
    for g in &rep.genres {
        println!(
            "  {:<18} line={:.2} word={:.2} cov={:.2} iou={:.2} err={:.2}px cer={:.3} ssim={:.3} lpips={:.3} luma={:.1} {:.2}ms [{}]",
            g.genre,
            g.line_parity,
            g.word_parity,
            g.char_coverage,
            g.mean_layout_iou,
            g.coord_error_px,
            g.cer,
            g.ssim,
            g.lpips_proxy,
            g.bg_luma,
            g.elapsed_ms,
            if g.passed { "PASS" } else { "FAIL" },
        );
    }
    println!("Summary:");
    println!("  mean_layout_iou    = {:.4}", rep.mean_layout_iou);
    println!("  mean_cer           = {:.4}", rep.mean_cer);
    println!("  mean_ssim          = {:.4}", rep.mean_ssim);
    println!("  mean_lpips_proxy   = {:.4}", rep.mean_lpips_proxy);
    println!("  max_coord_error_px = {:.3} px", rep.max_coord_error_px);
    println!("  rss_peak_mb        = {:.2} MB", rep.rss_peak_mb);
    println!("  total_elapsed_ms   = {:.2} ms", rep.total_elapsed_ms);
    Ok(())
}

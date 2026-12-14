//! Stage 8.2.1 empirical ONNX Runtime EP optimization & operator pruning benchmark (`REQ-PERF-003`).

use docintel_bench::run_stage8_ep_and_pruning_benchmark;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rep = run_stage8_ep_and_pruning_benchmark(64, 64, 15)?;
    println!("=== Stage 8.2.1 ONNX EP Optimization & Pruning Benchmark (1x16x64x64 CNN+MLP) ===");
    println!("Auto selected EP        : {:?}", rep.auto_selected_provider);
    println!("CPU unoptimized (Level0): {:.3} ms", rep.cpu_unoptimized_ms);
    println!(
        "CPU optimized (Level3)  : {:.3} ms ({:.2}x speedup, max_abs_diff={:.2e})",
        rep.cpu_optimized_ms, rep.cpu_opt_speedup, rep.cpu_opt_max_abs_diff
    );
    println!(
        "Auto EP median          : {:.3} ms ({:.2}x vs baseline, max_abs_diff={:.2e})",
        rep.auto_ep_ms, rep.auto_vs_baseline_speedup, rep.auto_ep_max_abs_diff
    );
    println!(
        "Level3 graph nodes      : {} -> {} (-{} eliminated)",
        rep.graph_opt.baseline_nodes, rep.graph_opt.optimized_nodes, rep.graph_opt.nodes_eliminated
    );
    println!(
        "ORT operator pruning    : {} / {} ops kept ({:.1}% ops pruned, ~{:.1}% est. mobile binary reduction)",
        rep.pruning.kept_operator_count,
        rep.pruning.full_ort_catalog_count,
        rep.pruning.operator_reduction_pct,
        rep.pruning.estimated_binary_reduction_pct
    );
    println!("Process working set RSS : {:.2} MB", rep.rss_peak_mb);
    Ok(())
}

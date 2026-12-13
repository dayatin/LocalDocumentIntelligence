---
name: performance-profiling
description: >-
  Use this skill when benchmarking latency, CPU, GPU/NPU execution providers,
  peak RSS memory, binary size, or battery/thermal throttling against Tier A/B/C
  resource budgets.
---

# Performance Profiling

## Purpose
Measure, optimize, and guard CPU, GPU/NPU, memory (RSS), latency, binary size, and thermal/battery efficiency against `docs/architecture/0.2.4-performance-resource-budgets.md`.

## Invocation Conditions
- Running `criterion` benchmarks (`docintel-bench`), profiling memory/allocations, tuning hardware EPs, or investigating latency/OOM regressions.

## Instructions
1. Always capture a **before** baseline measurement using `cargo bench -p docintel-bench` (or Flutter DevTools timeline/memory snapshot) before modifying code for performance.
2. Profile hot paths for unnecessary copies across Dart ↔ Rust ↔ native boundaries, unbounded buffer allocations, and thread oversubscription.
3. Verify streaming page-by-page execution under Tier A (<= 450 MB RSS, 1 worker), Tier B (<= 900 MB mobile / 1.5 GB laptop), and Tier C (<= 3.0 GB desktop) limits.
4. Benchmark hardware EPs (CoreML, XNNPACK, DirectML) against CPU fallback for both latency speedup and numeric parity.
5. Record verified before/after numbers, hardware specs, and command outputs in `PERFORMANCE.md`.

## Tools
- `cargo bench -p docintel-bench`, `criterion`, OS memory profilers, Flutter DevTools.

## Constraints
- **Never sacrifice correctness, content fidelity, or security bounds for speed.**
- Never fabricate or extrapolate unmeasured benchmark numbers.
- Flag any >15% p50/p95 latency or RSS regression for investigation or ADR.

## Expected Outputs
- Reproducible benchmark runs and updated `PERFORMANCE.md` entries with environment metadata.

## Validation Checklist
- [ ] Both before and after measurements recorded with identical corpus and hardware.
- [ ] Output correctness tests pass identically after optimization.
- [ ] Peak RSS and latency meet Tier A/B/C targets in `0.2.4`.
- [ ] No >15% regression introduced on unrelated benchmarks.

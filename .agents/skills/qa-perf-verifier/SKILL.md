---
name: qa-perf-verifier
description: >-
  Executes automated verification gates across Rust and Flutter, real-scan
  end-to-end integration tests, cargo-deny offline security checks, and RSS,
  latency, CER/WER, and SSIM/PSNR benchmarks. Use for subphase sign-off and
  regression validation. Do NOT use for exploratory feature design or UI styling.
---

# QA & Performance Verifier (`qa-perf-verifier`)

## Responsibilities
- Enforce the No-Mock Sign-Off rule: test against real scanned PDF/image fixtures (`tests/corpus/` and `docintel-core/tests/`).
- Measure and compare RSS (`<= 450 MB` Tier A cap), per-page latency, background `#FFFFFF` luminance, deskew accuracy, CER/WER, and SSIM/PSNR metrics.
- Run workspace-wide quality gates (`cargo fmt`, `cargo clippy -- -D warnings`, `cargo test --workspace --locked`, `cargo deny --offline check`, `flutter analyze`, `flutter test --timeout 30s`).

## Execution Protocol
1. Run targeted gate during implementation or full gate prior to marking any subphase `VERIFIED`:
   ```powershell
   python .agents/skills/qa-perf-verifier/scripts/run_qa_perf_gate.py --suite quick
   ```
2. For full Stage 1/2/3/4 sign-off, run `--suite full` and inspect exact failing assertions rather than masking or skipping tests.

## Black-Box Helper Script
- [run_qa_perf_gate.py](./scripts/run_qa_perf_gate.py) — Run with `--help` (`--suite quick|rust|flutter|security|full`).

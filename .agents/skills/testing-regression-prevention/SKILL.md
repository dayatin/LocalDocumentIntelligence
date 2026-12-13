---
name: testing-regression-prevention
description: >-
  Use this skill when designing or running unit, integration, E2E, regression,
  corpus accuracy, or coverage tests across Rust crates and Flutter UI.
---

# Testing and Regression Prevention

## Purpose
Achieve >= 95% meaningful test coverage on critical processing/business logic, validate semantic document outputs (not just exit codes), and prevent regressions across all completed subphases.

## Invocation Conditions
- Writing tests for any new subphase or bug fix.
- Expanding or validating the 10-category representative document test corpus.
- Auditing coverage or running pre-completion regression checks.

## Instructions
1. Write **real, semantic tests** that assert actual document outcomes: page count, page order, text CER/WER, bounding-box alignment, schema-valid DOCX/PDF exports, and round-trip persistence.
2. Cover edge cases and failure paths: empty/corrupted PDFs, decompression bombs, rotated/skewed scans, multi-column layouts, tables/math, multilingual text, cancellation mid-batch, and low-RAM limits.
3. Run the full affected Rust (`cargo test --workspace`) and Flutter (`flutter test`) suites to verify zero regressions in prior approved subphases.
4. Measure coverage on critical crates (`cargo llvm-cov`) and verify >= 95% meaningful coverage on critical processing/business logic.
5. Record exact test commands, environment details, pass/fail counts, and coverage numbers in the Subphase Completion Report.

## Tools
- `cargo test`, `cargo llvm-cov`, `flutter test`, 10-category representative document corpus (`tests/corpus/`).

## Constraints
- **No mock/fake tests disguised as real integration tests**; no silently skipped or ignored failing tests.
- Never claim tests pass without actually executing them in the current state.

## Expected Outputs
- Deterministic, repeatable test suites with executed command logs and coverage metrics.

## Validation Checklist
- [ ] All unit, integration, and regression tests executed and passing (`0` failures).
- [ ] Critical processing/business logic meets `>= 95%` meaningful coverage target.
- [ ] Semantic outputs validated (page count, order, accuracy, schema validity).
- [ ] Zero regressions in previously approved subphases.

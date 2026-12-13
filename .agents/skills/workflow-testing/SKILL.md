---
name: workflow-testing
description: >-
  Reusable automated testing and coverage workflow. Use to execute unit,
  integration, regression, corpus, and coverage checks before subphase sign-off.
---

# Testing Workflow

## Purpose
Execute deterministic Rust and Flutter test suites, validate semantic document outputs, enforce >= 95% coverage on critical logic, and confirm zero regressions.

## Invocation Conditions
- After implementing changes in any subphase and before running `workflow-code-review`.
- When investigating regressions or adding corpus test cases.

## Instructions
1. Run formatting and static analysis:
   - Rust: `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings`
   - Flutter: `flutter analyze`
2. Execute full unit and integration suites:
   - Rust: `cargo test --workspace`
   - Flutter: `flutter test`
3. For critical processing crates, run coverage (`cargo llvm-cov --workspace`) and verify `>= 95%` meaningful coverage on critical business/processing logic.
4. For document processing subphases (Stages 2–6), verify semantic assertions (page count, ordering, CER/WER, schema-valid exports, corrupt-input rejection).
5. Capture exact commands, pass/fail counts, and environment details for the Subphase Completion Report.

## Tools
- `cargo fmt`, `cargo clippy`, `cargo test`, `cargo llvm-cov`, `flutter analyze`, `flutter test`.

## Constraints
- Never skip failing tests or weaken assertions to force a green run.
- If a test cannot run locally (e.g., iOS/macOS on Windows host), explicitly report it as `UNVERIFIED_LOCALLY (CI_REQUIRED)` — never report it as passed.

## Expected Outputs
- Executed command logs with exact pass/fail counts and coverage percentages.

## Validation Checklist
- [ ] Static analysis (`clippy` / `flutter analyze`) exits with 0 warnings/errors.
- [ ] All executed unit/integration/regression tests pass (`0` failures).
- [ ] Critical processing logic meets `>= 95%` coverage target.
- [ ] Semantic outputs validated (not just exit codes).

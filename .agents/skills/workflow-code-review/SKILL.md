---
name: workflow-code-review
description: >-
  Reusable independent code review workflow. Use before completing any
  implementation subphase to verify correctness, architecture adherence,
  zero-mock discipline, error handling, and test evidence.
---

# Code Review Workflow

## Purpose
Provide a structured, independent review gate challenging design choices, catching defects or AI deviations, and verifying real test evidence before a subphase is marked `VERIFIED`.

## Invocation Conditions
- Before finalizing any subphase that adds or modifies code, build configs, or architecture contracts.
- When acting as the **Independent Reviewer** agent.

## Instructions
1. Re-read the active subphase's objective, `REQ-*` IDs, and acceptance criteria in `ROADMAP.md`.
2. Inspect every changed file (`git diff` or file list) against `AGENTS.md` and `docs/architecture/0.2.3-architecture-and-interfaces.md`.
3. Check specifically for:
   - Mock, dummy, hardcoded, or fake success logic in production paths.
   - Silently ignored errors (`let _ = ...`, empty `catch`), `.unwrap()` on untrusted input, or inert UI controls.
   - Crate DAG violations or banned network/copyleft dependencies.
   - Missing `ResourceLimits`, `CancelToken`, or log redaction.
   - Shallow tests that only check exit codes instead of semantic document outputs.
4. Classify findings as `BLOCKER`, `HIGH`, `MEDIUM`, or `LOW`. Resolve all `BLOCKER` and `HIGH` items before marking the subphase `VERIFIED`.

## Tools
- `git diff`, `read_file`, `cargo clippy`, `flutter analyze`, `cargo deny check`.

## Constraints
- Never sign off without verifying actual executed test outputs.
- Do not expand scope during review; log non-blocking improvements in `TODO.md`.

## Expected Outputs
- Concise review verdict (`PASS` or `CHANGES_REQUIRED`) with concrete file/line findings and evidence.

## Validation Checklist
- [ ] All acceptance criteria for the active subphase verified.
- [ ] Zero `BLOCKER` or `HIGH` defects remaining.
- [ ] Zero mocks, silent errors, or inert controls found.
- [ ] Executed test evidence independently verified.

---
trigger: manual
description: Course-correction audit protocol triggered on >70% budget consumption, scope drift, stubs/mocks, or >2 consecutive build/test failures.
---

# Course-Correction Audit Protocol (`@course-correction-audit`)

## Mandatory Pre-Task Alignment Check (Before Every Subphase)
Before editing any file, review:
1. Original requirements & visual/functional target fidelity (`docs/MASTER_GAP_ANALYSIS_AND_ARCHITECTURE.md`).
2. Completed work, active subphase in `SUBPHASE_TRACKER.md`, dependencies, and pending work.
3. Open risks, technical debt, and architecture compliance (`AGENTS.md`, `privacy-zero-egress.md`, `rust-safety-ffi.md`, `flutter-ui-discipline.md`, `ocr-reconstruction-contract.md`).

## Deviation Recovery Protocol
Execute immediately when >70% time/token budget is used, out-of-scope edits occur, stubs/mocks/placeholders appear, visual readability fails, or >2 consecutive build/test failures happen:

1. **Stop & Scope Tagging:** Halt implementation; run `git status` and `git diff --stat`. Tag every modified file `[IN-SCOPE]` or `[OUT-OF-SCOPE]` against the active row in `SUBPHASE_TRACKER.md`.
2. **Immediate Drift Revert:** Revert all `[OUT-OF-SCOPE]` edits cleanly before touching anything else.
3. **Root-Cause Analysis & Gap Assessment:** Quote exact compiler/test/visual evidence verbatim, inspect only the 1–2 responsible functions, and write a minimal remediation plan before editing.
4. **Zero-Placeholder Enforcement:** Replace any `todo!()`, `unimplemented!()`, synthetic placeholder glyph/data, mock return, or skipped test with real implementation or mark `[!] Blocked` in `SUBPHASE_TRACKER.md`.
5. **Budget Reassessment:** Report elapsed time/token `(est.)` vs. budget. If remaining budget cannot complete the subphase safely, split remaining work into `SUBPHASE_TRACKER.md`, mark `[!] Blocked`, and wait for user approval.

---
trigger: manual
description: Course-correction audit protocol triggered on >70% budget consumption, scope drift, stubs/mocks, or >2 consecutive build/test failures.
---

# Course-Correction Audit Protocol (`@course-correction-audit`)

Execute immediately when >70% time/token budget is used, out-of-scope edits occur, stubs/mocks appear, or >2 consecutive build/test failures happen:

1. **Scope Tagging:** Run `git status` and `git diff --stat`. Tag every modified file `[IN-SCOPE]` or `[OUT-OF-SCOPE]` against the active row in `SUBPHASE_TRACKER.md`.
2. **Immediate Drift Revert:** Revert all `[OUT-OF-SCOPE]` edits cleanly before touching anything else.
3. **Stub Elimination:** Replace any `todo!()`, `unimplemented!()`, mock return, fake success, or skipped test with real implementation or document the exact blocker in `SUBPHASE_TRACKER.md`.
4. **Stop Guessing After 2 Failures:** Quote the exact compiler/test error verbatim, inspect only the 1–2 responsible functions, and form a minimal 1-step hypothesis before editing.
5. **Budget Reassessment:** Report elapsed time/token `(est.)` vs. `Max Time/Tokens`. If remaining budget cannot complete the subphase safely, split remaining work into `SUBPHASE_TRACKER.md`, mark `BLOCKED`, and wait for user confirmation.

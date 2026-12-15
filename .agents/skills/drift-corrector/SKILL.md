---
name: drift-corrector
description: >-
  Audits git status and diffs against the active SUBPHASE_TRACKER.md target files,
  detects out-of-scope changes, stubs, mocks, or repeated build/test failures, and
  enforces course correction or budget splitting. Use when >70% budget is spent,
  scope drift occurs, or >2 consecutive failures happen. Do NOT use for routine
  feature implementation when within budget and scope.
---

# Drift Corrector (`drift-corrector`)

## Auto-Trigger Conditions
Invoke immediately whenever:
- Elapsed time or estimated tokens exceed **70%** of subphase `Max Time/Tokens`.
- `git status` shows modified files outside the active subphase's `Target Files`.
- Stubs (`todo!()`, `unimplemented!()`, `onPressed: () {}`, fake returns) or skipped tests appear.
- More than **2** consecutive build or test runs fail on the same issue.

## Protocol
1. **Audit Diff & Stubs:**
   ```powershell
   python .agents/skills/drift-corrector/scripts/audit_drift.py --subphase <ID>
   ```
2. **Revert Out-of-Scope Edits:** Cleanly revert any `[OUT-OF-SCOPE]` file immediately.
3. **Kill Stubs & Stop Guessing:** Replace placeholders with real implementations and, after >2 failures, inspect only the 1–2 responsible functions before proposing a minimal 1-step fix.
4. **Escalate Budget Exhaustion:** If remaining budget is insufficient, split remaining work cleanly in `SUBPHASE_TRACKER.md` (`BLOCKED`) and wait for user approval.

## Black-Box Helper Script
- [audit_drift.py](./scripts/audit_drift.py) — Run with `--help` (`--subphase <ID> --scan-stubs`).

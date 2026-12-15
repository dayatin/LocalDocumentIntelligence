---
name: agent-orchestrator
description: >-
  Coordinates single-subphase execution, delegates non-overlapping Rust/Flutter
  tasks, enforces time and token budgets, and updates SUBPHASE_TRACKER.md.
  Use when planning a newly approved subphase, checking tracker readiness,
  or closing a verified subphase gate. Do NOT use for writing Rust OCR/image
  kernels, authoring Flutter widgets directly, or bypassing subphase approvals.
---

# Agent Orchestrator (`agent-orchestrator`)

## Scope & Responsibilities
- Enforces the mandatory **Explore -> Plan -> Execute -> Verify** cycle for **exactly one** approved subphase in [SUBPHASE_TRACKER.md](../../../SUBPHASE_TRACKER.md).
- Delegates independent non-overlapping research or implementation subtasks while preventing concurrent edits to the same file.
- Monitors budget consumption (`70%` reassess, `85%` drop optional scope, `100%` hard-stop) and invokes `drift-corrector` (`@course-correction-audit`) on any breach.

## Workflow Steps
1. **Check Gate State:** Inspect the next eligible subphase and ensure zero uncommitted out-of-scope edits exist:
   ```powershell
   python .agents/skills/agent-orchestrator/scripts/orchestrate_subphase.py --next
   ```
2. **Declare Subphase Plan:** Before editing code, state target ID, skill(s), target files, verify command, and max time/token budget. Mark the active row `IN_PROGRESS` in `SUBPHASE_TRACKER.md`.
3. **Coordinate Execution:** Route Rust OCR/image work to `rust-ocr-image-engineer`, layout/PDF/DOCX work to `rust-reconstruct-engineer`, UI wiring to `flutter-config-ui-engineer`, and acceptance checks to `qa-perf-verifier`.
4. **Verify & Close Gate:** Record exact command outputs, elapsed time, estimated token usage (`(est.)`), and commit SHA in `SUBPHASE_TRACKER.md` (`VERIFIED`), update `PROJECT_STATUS.md`, and **HARD STOP** waiting for `PROCEED TO <ID>`.

## Black-Box Helper Script
- [orchestrate_subphase.py](./scripts/orchestrate_subphase.py) — Run with `--help` to inspect options (`--next`, `--status`, `--check-gate <ID>`).

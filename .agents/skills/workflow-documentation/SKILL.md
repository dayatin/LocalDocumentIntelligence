---
name: workflow-documentation
description: >-
  Reusable documentation and traceability update workflow. Use at the end of
  every subphase to update PROJECT_STATUS.md, append-only CHANGELOG.md/TODO.md,
  REQUIREMENTS.md, DECISIONS.md, and ARCHITECTURE.md.
---

# Documentation Workflow

## Purpose
Keep all 20 governance documents synchronized with implementation, enforce append-only history, and maintain end-to-end `REQ-*` traceability.

## Invocation Conditions
- At the end of every subphase before presenting the 15-point Subphase Completion Report.
- Whenever a technical decision (ADR), new dependency, or performance benchmark is introduced.

## Instructions
1. Update `PROJECT_STATUS.md`: mark prior user-approved subphase `APPROVED`, set active subphase to `VERIFIED` (or `BLOCKED`/`IN_PROGRESS` if any gate failed), and record actual time, proxy `(est.)` tokens, and verifiable evidence.
2. **Append** (never overwrite or delete) dated entries to `CHANGELOG.md` and `TODO.md` (once initialized in `0.3.5`).
3. Update `REQUIREMENTS.md` traceability rows for any `REQ-*` advanced in this subphase.
4. Record architectural or stack trade-offs as numbered ADRs in `DECISIONS.md`; update `THIRD_PARTY_NOTICES.md` and `PROJECT_TREE.md` when dependencies or crate/directory layouts change.
5. Programmatically verify file existence, counts, and internal markdown links before reporting completion.

## Tools
- `read_file`, `edit_file`, `write_file`, PowerShell verification commands.

## Constraints
- Never overwrite or delete historical lines in `TODO.md` or `CHANGELOG.md`.
- Never claim documentation is updated without verifying files on disk.

## Expected Outputs
- Synchronized governance docs and verified link/count evidence.

## Validation Checklist
- [ ] `PROJECT_STATUS.md` updated accurately with status, time, tokens `(est.)`, and evidence.
- [ ] `CHANGELOG.md` and `TODO.md` modified strictly append-only.
- [ ] `REQUIREMENTS.md` and `DECISIONS.md` reflect all changes from the subphase.
- [ ] All referenced files and counts verified programmatically.

---
name: docs-requirements-traceability
description: >-
  Use this skill when creating or updating project documentation, maintaining
  REQ-* traceability matrices, recording ADRs in DECISIONS.md, or appending to
  TODO.md, CHANGELOG.md, and PROJECT_STATUS.md.
---

# Documentation and Requirement Traceability

## Purpose
Keep all 20 core project documents accurate, synchronized with code, and linked end-to-end across `Requirement → Design → Implementation → Tests → Validation Evidence → Completion Status`.

## Invocation Conditions
- Completing any subphase (updating `PROJECT_STATUS.md`, `CHANGELOG.md`, `TODO.md`, `REQUIREMENTS.md`).
- Recording an architectural decision (`DECISIONS.md`) or updating `ARCHITECTURE.md`, `PROJECT_TREE.md`, `PERFORMANCE.md`, or `THIRD_PARTY_NOTICES.md`.

## Instructions
1. Preserve **append-only history** in `TODO.md` and `CHANGELOG.md` — never delete or overwrite historical entries; record corrections as dated additions.
2. Maintain exact `REQ-*` ID links in `REQUIREMENTS.md` referencing design docs, implementing crates/files, test suites, and observed evidence.
3. Update `PROJECT_STATUS.md` after every subphase (`VERIFIED` until user approves → `APPROVED`), recording actual time, proxy token estimates labeled `(est.)`, and verifiable evidence.
4. Keep `DECISIONS.md` synchronized with all `ADR-*` choices and trade-offs.
5. Verify all internal file links and counts programmatically before reporting completion.

## Tools
- `read_file`, `edit_file`, `write_file`, PowerShell link/count verification commands.

## Constraints
- Never claim a requirement is complete without executed test/command evidence.
- Never alter approved requirements silently; escalate scope or requirement changes for user approval.

## Expected Outputs
- Accurate, cross-linked project documentation with verified `REQ-*` traceability and append-only history.

## Validation Checklist
- [ ] `PROJECT_STATUS.md` reflects exact current subphase state and evidence.
- [ ] `TODO.md` and `CHANGELOG.md` history preserved append-only.
- [ ] All `REQ-*` IDs and file links verified against disk.
- [ ] No stale metrics or unverified claims present.

---
name: workflow-deviation-recovery
description: >-
  Reusable AI deviation detection and course-correction workflow. Use
  immediately when detecting scope creep, mock implementations, budget
  overruns (>=70%/85%/100%), ignored test failures, or architectural drift.
---

# AI Deviation Detection and Recovery Workflow

## Purpose
Detect and immediately arrest AI model drift, scope expansion, redundant analysis, mock/fake implementations, license violations, or budget overruns without wasting valid completed work.

## Invocation Conditions
- Whenever budget consumption reaches **70%** (reassess), **85%** (drop optional work), or **100%** (hard stop).
- Whenever any of the 13 deviation signals occur: scope creep, unrequested features, repeated analysis, excessive tokens, unnecessary refactoring, unauthorized architecture change, incomplete work marked complete, mock/fake tests, missing integration, ignored failures, license violations, performance regressions, or broken prior features.

## Instructions
1. **Interrupt Immediately:** Stop the deviating action before further tokens or code are wasted.
2. **Re-Anchor:** Re-read the active subphase's exact objective, `REQ-*` list, and acceptance criteria in `ROADMAP.md` and `AGENTS.md`.
3. **Triage State:** Classify current workspace changes into:
   - *Valid & reusable* (keep)
   - *Incomplete* (finish only what acceptance criteria require)
   - *Incorrect / out-of-scope* (revert via `git checkout -- <file>` or `edit_file`)
4. **Recalculate Budgets:** Assess remaining time and proxy token budget against the active subphase hard cap.
5. **Reassign or Escalate:** Reassign to a better-suited specialized agent if needed; if a requirement/architecture change or budget extension (>100%) is unavoidable, **STOP** and present the blocker, actual consumption, and recovery plan to the user for approval.

## Tools
- `git status`, `git diff`, `ROADMAP.md`, `PROJECT_STATUS.md`, `AGENTS.md`.

## Constraints
- Never silently exceed the subphase hard budget cap.
- Never sacrifice correctness, real tests, or security checks just to save tokens.
- Reuse valid work instead of restarting from scratch unnecessarily.

## Expected Outputs
- Re-anchored task state, reverted harmful/out-of-scope edits, and (if at 100% budget or blocked) a concise Blocker & Recovery Plan for user approval.

## Validation Checklist
- [ ] Deviation root cause identified and stopped.
- [ ] Out-of-scope or harmful changes reverted; valid work preserved.
- [ ] Active work strictly aligned with approved subphase acceptance criteria.
- [ ] Budget status transparently reported to the user.

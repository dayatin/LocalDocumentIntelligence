---
description: Antigravity workspace entry rules for the Local-First Cross-Platform Document Intelligence Platform.
---

# Antigravity Workspace Rules (`GEMINI.md`)

This workspace follows the binding Global Engineering Contract in `AGENTS.md` (loaded alongside this file at workspace root).

## Antigravity-Specific Execution Rules

1. **Progressive Disclosure:** Activate project skills in `.agents/skills/<name>/SKILL.md` and contextual rules in `.agents/rules/` only when relevant to the active subphase.
2. **Multi-Agent Coordination:**
   - Use `invoke_subagent` / `define_subagent` for independent parallel research, review, or non-overlapping module tasks within the **currently approved subphase only**.
   - Never allow two agents to edit the same file concurrently.
   - Require every subagent to report changed files, test commands/results, and unresolved risks.
   - Principal Architect resolves design conflicts; Independent Reviewer validates critical subphases before completion.
3. **Supported Configuration Only:** Follow Antigravity's verified customization formats (`AGENTS.md`, `GEMINI.md`, `.agents/rules/*.md`, `.agents/skills/*/SKILL.md`). Never invent unsupported schema keys.
4. **Source of Truth Files:**
   - Current subphase & status: `PROJECT_STATUS.md`
   - Refined subphase roadmap & budgets: `ROADMAP.md`
   - Architecture & interfaces: `ARCHITECTURE.md` (detailed trait/schema reference: `docs/architecture/0.2.3-architecture-and-interfaces.md`)
   - License & threat baseline: `docs/audit/0.1.3-dependency-licensing-security-audit.md`

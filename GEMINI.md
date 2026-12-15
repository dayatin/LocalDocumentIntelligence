---
description: Antigravity workspace entry rules and execution protocol for DocIntel.
---

# Antigravity Workspace Rules (`GEMINI.md`)

Workspace entry contract paired with `AGENTS.md` (baseline `b033919`, tracker `SUBPHASE_TRACKER.md`).

1. **Progressive Disclosure:** Load flat contextual rules in `.agents/rules/*.md` and domain skills in `.agents/skills/<name>/SKILL.md` strictly as needed for the active subphase.
2. **Multi-Agent Orchestration:**
   - Assign subagents only to independent, non-overlapping tasks within the **single currently approved subphase**.
   - Never let two agents edit the same file concurrently.
   - Require every subagent to report changed files, executed verification commands/outputs, and unresolved risks.
3. **Supported Configuration Only:** Use Antigravity's verified schema (`AGENTS.md`, `GEMINI.md`, flat `.agents/rules/*.md` with `trigger` YAML frontmatter, `.agents/skills/<name>/SKILL.md`).
4. **Canonical Sources of Truth:**
   - Active subphase execution tracker: `SUBPHASE_TRACKER.md`
   - Historical & release status: `PROJECT_STATUS.md` / `ROADMAP.md`
   - Architecture & ADRs: `ARCHITECTURE.md` / `DECISIONS.md`

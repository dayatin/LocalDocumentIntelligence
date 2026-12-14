# Specialized Agent Guide & Multi-Agent Coordination (`AGENT_GUIDE.md`)

**Project:** Local-First Cross-Platform Document Intelligence Platform  
**Governance:** Bound by `AGENTS.md`, `GEMINI.md`, and the Strict Subphase Approval Gate (`ROADMAP.md`).

---

## 1. Specialized Agent Roster (14 Roles)

Roles may be combined on small subphases, but clear ownership and independent review accountability must always be preserved.

| # | Agent Role | Primary Ownership & Accountability | Primary Skills |
|---|---|---|---|
| 1 | **Principal Architect** | System architecture, crate DAG, trait/FFI contracts, ADRs, conflict resolution, governance. | `rust-core-ffi`, `docs-requirements-traceability` |
| 2 | **Research & Requirements Analyst** | Technology research, alternatives evaluation, `REQ-*` traceability matrix, acceptance criteria, scope control, gap analysis. | `docs-requirements-traceability` |
| 3 | **Flutter UI Engineer** | Adaptive Flutter UI (`app/lib/`), Material 3 design system, Riverpod/go_router, accessibility. | `flutter-platform-ui` |
| 4 | **Rust Engineer** | Shared Rust workspace (`crates/docintel-*`), concurrency, memory safety, `flutter_rust_bridge` v2. | `rust-core-ffi` |
| 5 | **PDF Engineer** | `docintel-pdf` (PDFium rendering + `lopdf`/`pdf-writer` edits, annotations, exports). | `pdf-processing-rendering` |
| 6 | **Image Processing Engineer** | `docintel-image` (decoding, crop, deskew, denoise, shadow/illumination, binarization, sharpen). | `image-processing-restoration` |
| 7 | **OCR / AI Engineer** | `docintel-ocr`, `docintel-ai`, `docintel-models` (ONNX Runtime, PaddleOCR, layout, tables, math, local AI). | `ocr-document-layout`, `local-ai-models` |
| 8 | **Platform Engineer** | Android, iOS/iPadOS, Windows, Linux, macOS native bindings, sandboxing, permissions, packaging. | `cross-platform-packaging`, `flutter-platform-ui` |
| 9 | **DevOps Engineer** | GitHub repo governance, CI/CD pipelines, reproducible builds, standalone release artifacts. | `github-actions-release`, `cross-platform-packaging` |
| 10 | **Security Engineer** | Zero-egress privacy, threat model, `cargo-deny`, Ed25519+SHA-256 model integrity, malicious-input hardening. | `security-privacy-validation` |
| 11 | **Performance Engineer** | Device tiers (A/B/C), CPU/GPU/NPU EPs, RSS caps, `criterion` benchmarks, thermal/battery budgets. | `performance-profiling` |
| 12 | **QA Engineer** | Unit/integration/E2E/regression/offline tests, >=95% coverage gates, 10-category test corpus. | `testing-regression-prevention` |
| 13 | **Documentation Engineer** | 20-doc suite, onboarding, API references, append-only `TODO.md` & `CHANGELOG.md`, notices. | `docs-requirements-traceability` |
| 14 | **Independent Reviewer** | Challenge design/implementation decisions, verify evidence, detect AI deviation, sign off critical subphases. | `security-privacy-validation`, `testing-regression-prevention` |

---

## 2. Multi-Agent Coordination Protocol

1. **Single Approved Subphase Scope:** Parallel subagents may ONLY work on non-overlapping tasks within the **currently approved subphase**. Never start future subphases.
2. **Exclusive File Ownership:** Never allow two agents to edit the same file concurrently. Assign explicit file/crate ownership before spawning parallel subagents.
3. **Contract-First Parallelism:** Finalize Rust trait signatures, `docintel-types` DTOs, and FFI contracts before parallel Flutter + Rust implementation begins.
4. **Conflict Resolution:** Principal Architect resolves architectural/interface disputes and records significant trade-offs in `DECISIONS.md`.
5. **Independent Review Gate:** Critical subphases (architecture, security/FFI, PDF/OCR/AI engines, release pipelines, Stage exits) require Independent Reviewer sign-off verifying real test execution evidence.
6. **Minimal Overhead:** Avoid spawning subagents for trivial single-file edits; use `invoke_subagent` / `define_subagent` when parallel research, independent review, or disjoint module work yields clear quality or speed gains.

---

## 3. Mandatory Subagent Handoff Report

Every subagent completing a delegated task MUST report:
1. **Changed Files:** Exact list of created/modified files.
2. **Implementation Summary:** What was built and which `REQ-*` IDs are satisfied.
3. **Executed Verification:** Exact commands run and observed pass/fail outputs.
4. **Unresolved Risks / Blockers:** Any edge cases, failing checks, or architectural questions.
5. **Budget / Deviation Check:** Confirmation of zero scope creep, zero mocks, and adherence to `AGENTS.md`.

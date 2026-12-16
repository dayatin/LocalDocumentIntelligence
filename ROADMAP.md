# Master Development Roadmap — Local-First Cross-Platform Document Intelligence Platform

**Version:** 1.0 (Stage 0 Baseline — Subphase `0.2.5`)  
**Date:** 2026-12-13  
**Owners:** Principal Architect, Requirements Analyst, QA Engineer, Independent Reviewer  
**Governance:** Strict one-subphase-at-a-time execution gate. Every subphase must reach `VERIFIED` and explicit user `APPROVED` status before the next subphase begins.

---

## 1. Budget Estimation & Control Policy

- **Time Estimates:** Report active AI engineering time (excludes automated CI wait & human approval wait). Hard cap = `~1.25x–1.30x` expected.
- **Token Estimates (Proxy):** Because the IDE does not expose hidden token counters, all token budgets are auditable proxy estimates broken down as:
  - Planning & analysis (~18%) | Implementation (~45%) | Testing & debugging (~20%) | Coordination (~5%) | Review & docs (~12%).
  - Best-case = `0.8x` expected | Conservative = `1.2x` expected | **Hard Cap = `1.25x–1.30x` expected**.
- **Budget Control Thresholds:** `70%` reassess progress/risks → `85%` stop optional work, prioritize acceptance criteria → `100%` hard stop, report blocker & request revised budget.
- **Rollback Policy:** Every subphase works on clean Git commits/branches (post-`0.3.4`). Failed or regressed subphases revert cleanly via `git revert` without altering prior `APPROVED` subphases.

---

## 2. Stage 0 — Project Audit and Engineering Foundation

| ID | Phase & Subphase Objective | REQ Coverage | Deps | Agents | Cx | Time (Exp/Max) | Tokens (Exp/Max) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `0.1.1` | Repository & Git inspection (read-only) | `REQ-GOV-004` | None | Arch, Plat, DevOps | 1 | 3m / 5m | 12k / 16k | Empty repo, Git, toolchains & AGY verified; 0 files modified. (`APPROVED`) |
| `0.1.2` | Existing feature audit (greenfield baseline) | `REQ-GOV-001` | `0.1.1` | Req, Arch | 1 | 3m / 6m | 7k / 9.5k | Zero-legacy baseline recorded; `PROJECT_STATUS.md` initialized. (`APPROVED`) |
| `0.1.3` | Dependency, licensing & security audit | `REQ-SEC-001..007` | `0.1.2` | Sec, Arch, Rev | 2 | 5m / 9m | 9.5k / 12.5k | 17-tech license matrix, Tier 1–3 policy & threat baseline. (`APPROVED`) |
| `0.1.4` | Requirements gap analysis (`REQ-*` catalog) | All 87 `REQ-*` | `0.1.3` | Req, Arch, QA | 2 | 6m / 10m | 11k / 14.5k | 87 `REQ-*` IDs mapped to target stages + toolchain gaps. (`APPROVED`) |
| `0.2.1` | Platform feasibility assessment (5 OSes) | `REQ-PLAT-001..006` | `0.1.4` | Plat, Arch, Perf, DevOps | 3 | 6m / 11m | 10.5k / 14k | 5-OS ABI/FFI/EP/sandboxing/CI signing matrix verified. (`APPROVED`) |
| `0.2.2` | Technology benchmarking & selection | `REQ-ARCH-*`, `ADR-001..008` | `0.2.1` | Arch, PDF, Img, OCR, Rev | 3 | 6m / 11m | 10.5k / 14k | 8 subsystem selections + empirical benchmark plan. (`APPROVED`) |
| `0.2.3` | Architecture & interface definitions | `REQ-ARCH-001..006` | `0.2.2` | Arch, Rust, UI, Sec | 4 | 7m / 12m | 12k / 15.5k | Mermaid DAG, 11 crates, Flutter map, 5 traits, IR & DB schema. (`APPROVED`) |
| `0.2.4` | Performance & resource budgets | `REQ-PERF-001..006` | `0.2.3` | Perf, Arch, Plat | 2 | 5m / 9m | 8.5k / 11.5k | 3 device tiers, latency/RAM/EP caps & `ResourceLimits`. (`APPROVED`) |
| `0.2.5` | Complete staged development roadmap | `REQ-GOV-001`, All `REQ-*` | `0.2.4` | Arch, Req, QA, Rev | 4 | 8m / 14m | 14k / 18.5k | Canonical `ROADMAP.md` covering Stages 0–10 + budgets. (`VERIFIED`) |
| `0.3.1` | Global engineering contract (`AGENTS.md`, `GEMINI.md`) | `REQ-GOV-003` | `0.2.5` | Arch, Sec, QA | 2 | 6m / 10m | 11k / 14.5k | Root Antigravity contract rules active & verified. |
| `0.3.2` | 14 Specialized agent roles & 12 project skills | `REQ-GOV-002` | `0.3.1` | Arch, Docs | 4 | 12m / 18m | 22k / 28k | `AGENT_GUIDE.md` + 12 valid `.agents/skills/*/SKILL.md`. |
| `0.3.3` | Antigravity rules & reusable workflows | `REQ-GOV-003` | `0.3.2` | Arch, QA, Sec | 3 | 8m / 13m | 14k / 18k | `.agents/rules/*.md` + review/test/sec/docs/release/recovery workflows. |
| `0.3.4` | GitHub repo init & project governance | `REQ-GOV-004` | `0.3.3` | DevOps, Sec | 2 | 6m / 10m | 10k / 13k | `git init` (`main`), `.gitignore`, `.gitattributes`, PR/issue templates, `CODEOWNERS`. |
| `0.3.5` | Full 20-doc suite & traceability tracking | `REQ-GOV-001` | `0.3.4` | Docs, Req, Rev | 4 | 14m / 20m | 24k / 31k | All 20 required docs created, linked, append-only logs & Stage 0 independent sign-off. |

---

## 3. Stage 1 — Cross-Platform Application Foundation

| ID | Phase & Subphase Objective | REQ Coverage | Deps | Agents | Cx | Time (Exp/Max) | Tokens (Exp/Max) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `1.1.1` | Cargo workspace & 11 crate skeletons + `deny.toml` | `REQ-ARCH-002`, `REQ-SEC-001` | Stage 0 | Rust, DevOps, Sec | 3 | 12m / 18m | 18k / 24k | `cargo check --workspace` & `cargo test` pass; network crates banned in processing crates. |
| `1.1.2` | Flutter app scaffold (5 targets) & `native_deps.lock.json` | `REQ-PLAT-001..005`, `REQ-ARCH-001` | `1.1.1` | UI, Plat | 3 | 12m / 18m | 18k / 24k | `flutter analyze` & `flutter test` pass across generated 5-platform runner dirs. |
| `1.2.1` | Design system, Material 3 light/dark theme & breakpoints | `REQ-ARCH-001`, `REQ-UX-006`, `REQ-UX-008` | `1.1.2` | UI | 3 | 15m / 22m | 22k / 29k | Theme tokens, adaptive shell & golden widget tests pass. |
| `1.2.2` | Navigation (`go_router`), Riverpod state & zero-inert-control shell | `REQ-ARCH-001`, `REQ-UX-007` | `1.2.1` | UI, QA | 3 | 14m / 20m | 20k / 26k | All routes reachable, keyboard navigable, zero dead buttons. |
| `1.3.1` | `docintel-types` domain models, `ResourceLimits` & `DocIntelError` | `REQ-ARCH-002`, `REQ-PERF-001` | `1.1.1` | Rust | 3 | 14m / 20m | 20k / 26k | >=95% unit coverage on types, validation & limits. |
| `1.3.2` | `flutter_rust_bridge` v2 integration, panic guard & stream probe | `REQ-ARCH-003`, `REQ-PERF-002` | `1.3.1`, `1.2.2` | Rust, UI, Plat | 4 | 20m / 28m | 28k / 36k | Real Dart→Rust async call, stream progress & zero-copy buffer test pass. |
| `1.4.1` | Desktop integrations (Windows/Linux/macOS file pickers & paths) | `REQ-PLAT-003..006` | `1.3.2` | Plat, UI | 3 | 16m / 24m | 22k / 29k | App-private dirs & native file pickers verified. |
| `1.4.2` | Mobile integrations (Android SAF/Foreground svc & iOS sandbox) | `REQ-PLAT-001..002`, `REQ-PLAT-006` | `1.3.2` | Plat | 4 | 18m / 26m | 24k / 31k | Manifests, entitlements & scoped storage wrappers validated. |
| `1.5.1` | `docintel-storage` SQLite + FTS5 migrations & blob store | `REQ-ARCH-004`, `REQ-SEC-006` | `1.3.1` | Rust, Sec | 4 | 18m / 26m | 25k / 33k | Migration, CRUD, FTS5 search, RAII temp cleanup tests >=95% cov. |
| `1.5.2` | Optional SQLCipher encryption & OS secure key storage hook | `REQ-ARCH-004`, `REQ-SEC-006` | `1.5.1` | Rust, Sec, Plat | 4 | 16m / 24m | 22k / 29k | Encrypted DB open/wrong-key-reject/rekey tests pass. |
| `1.6.1` | Redacted structured logging & bounded job scheduler (`docintel-core`) | `REQ-ARCH-005`, `REQ-PERF-001`, `REQ-SEC-004` | `1.5.1` | Rust, Perf, Sec | 4 | 18m / 26m | 24k / 31k | Concurrency cap, cancellation (<150 ms), checkpoint resume & log-redaction tests pass. |

---

## 4. Stage 2 — PDF and Document Engine

| ID | Phase & Subphase Objective | REQ Coverage | Deps | Agents | Cx | Time (Exp/Max) | Tokens (Exp/Max) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `2.1.1` | PDFium loader (`pdfium-render`), malicious guards & test corpus setup | `REQ-PDF-001`, `REQ-SEC-007`, `REQ-QA-003` | Stage 1 | PDF, Sec, QA | 4 | 20m / 28m | 28k / 36k | Clean + corrupted/malicious PDF tests pass; page count & RGBA render verified. |
| `2.1.2` | Progressive tiled renderer & LRU tile cache | `REQ-PDF-001`, `REQ-PERF-002` | `2.1.1` | PDF, Perf | 4 | 18m / 26m | 24k / 31k | 150/300 DPI render latency within Tier budgets; bounded cache RSS verified. |
| `2.2.1` | Document viewer UI, thumbnails, outline/bookmarks & zoom | `REQ-PDF-002`, `REQ-UX-002` | `2.1.2` | UI, PDF | 3 | 18m / 26m | 24k / 31k | Interactive viewer widget & integration tests pass at 60 fps. |
| `2.3.1` | PDF metadata & document properties read/write | `REQ-PDF-003` | `2.1.1` | PDF | 2 | 10m / 15m | 14k / 18k | Round-trip metadata persistence verified across PDFium & `lopdf`. |
| `2.4.1` | Page extraction, merge, split, reorder, delete & rotate (`lopdf`) | `REQ-PDF-004` | `2.1.1` | PDF, QA | 4 | 18m / 26m | 25k / 33k | Output PDFs pass validity, page count & ordering assertions (>=95% cov). |
| `2.5.1` | Embedded text & image extraction with page coordinates | `REQ-PDF-005` | `2.1.1` | PDF | 3 | 15m / 22m | 20k / 26k | Ground-truth text & image extraction tests pass. |
| `2.6.1` | PDF annotations (highlight, note, ink/box) persistence & reload | `REQ-PDF-006` | `2.2.1`, `2.4.1` | PDF, UI | 4 | 20m / 28m | 28k / 36k | Annotations save into valid PDF and re-render identically. |
| `2.7.1` | Export & format conversion (PDF, PNG/JPEG/TIFF, TXT/MD/JSON) | `REQ-PDF-007` | `2.5.1` | PDF, QA | 3 | 15m / 22m | 20k / 26k | All export formats validated by schema/decoder checks. |

---

## 5. Stage 3 — Image Processing and Restoration

| ID | Phase & Subphase Objective | REQ Coverage | Deps | Agents | Cx | Time (Exp/Max) | Tokens (Exp/Max) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `3.1.1` | Safe multi-format decoder, EXIF orientation & bomb guards | `REQ-IMG-001`, `REQ-SEC-007` | Stage 1 | Img, Sec | 3 | 14m / 20m | 19k / 25k | PNG/JPEG/TIFF/WebP decode + decompression-bomb rejection tests pass. |
| `3.2.1` | Automatic page boundary detection & cropping | `REQ-IMG-002` | `3.1.1` | Img, QA | 4 | 18m / 26m | 25k / 33k | Page-quad IoU >=0.90 on scan corpus; manual quad override supported. |
| `3.3.1` | Perspective correction (homography) & fine deskewing | `REQ-IMG-003` | `3.2.1` | Img | 4 | 18m / 26m | 25k / 33k | Residual skew <0.5° on rotated/skewed corpus. |
| `3.4.1` | Noise, speckle & bleed-through artifact removal | `REQ-IMG-004` | `3.1.1` | Img | 3 | 15m / 22m | 20k / 26k | Preserves fine glyphs; PSNR/SSIM & zero content-deletion tests pass. |
| `3.5.1` | Shadow & uneven background illumination correction | `REQ-IMG-005` | `3.4.1` | Img | 4 | 16m / 24m | 22k / 29k | Background illumination uniformity improved without erasing strokes. |
| `3.6.1` | Contrast, white-balance, grayscale & Sauvola binarization | `REQ-IMG-006` | `3.5.1` | Img | 3 | 15m / 22m | 20k / 26k | Color/grayscale/B&W restoration modes verified on low-contrast scans. |
| `3.7.1` | Non-hallucinatory sharpening & resolution scaling | `REQ-IMG-007` | `3.6.1` | Img, Perf | 3 | 14m / 20m | 19k / 25k | Unsharp mask / Lanczos scaling validated; benchmark vs OpenCV gate recorded. |
| `3.8.1` | Batch restoration pipeline & quality comparison metrics | `REQ-IMG-008`, `REQ-UX-003` | `3.7.1` | Img, UI, Perf | 3 | 16m / 24m | 22k / 29k | Streaming batch restoration within RAM caps + before/after metrics verified. |

---

## 6. Stage 4 — OCR and Document Intelligence

| ID | Phase & Subphase Objective | REQ Coverage | Deps | Agents | Cx | Time (Exp/Max) | Tokens (Exp/Max) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `4.1.1` | `docintel-ocr` runtime abstraction & local model registry link | `REQ-OCR-001` | `1.6.1`, `6.1.1` (or ORT stub-free init) | OCR, Rust | 4 | 18m / 26m | 25k / 33k | Real ONNX Runtime OCR session loads verified local model; zero network calls. |
| `4.2.1` | Offline language packs & multilingual recognition | `REQ-OCR-002` | `4.1.1` | OCR, QA | 3 | 15m / 22m | 20k / 26k | Multi-script corpus (Latin + non-Latin) passes CER thresholds. |
| `4.3.1` | PaddleOCR DBNet detection + CTC recognition + confidence scores | `REQ-OCR-003` | `4.1.1` | OCR, Perf | 5 | 24m / 34m | 32k / 42k | Clean CER <1.5%, degraded CER <5%, calibrated per-word confidence. |
| `4.4.1` | Reading order & multi-column layout analysis | `REQ-OCR-004` | `4.3.1` | OCR | 4 | 20m / 28m | 27k / 35k | Multi-column & complex layout reading-order accuracy verified. |
| `4.5.1` | Table detection, cell structure & CSV/JSON extraction | `REQ-OCR-005` | `4.4.1` | OCR, QA | 5 | 22m / 30m | 30k / 39k | Table cell structure & CSV/JSON export validated against ground truth. |
| `4.6.1` | Mathematical expressions & technical content recognition | `REQ-OCR-006` | `4.4.1` | OCR | 4 | 18m / 26m | 25k / 33k | Formula detection & LaTeX output validated on math corpus. |
| `4.7.1` | Handwriting recognition & explicit uncertainty indicators | `REQ-OCR-007` | `4.3.1` | OCR, UI | 4 | 16m / 24m | 22k / 29k | Low-confidence handwriting flagged explicitly; never silently fabricated. |
| `4.8.1` | Searchable PDF (invisible text layer) & structured exports | `REQ-OCR-008` | `4.4.1`, `2.4.1` | OCR, PDF | 4 | 18m / 26m | 24k / 31k | Searchable PDF text alignment & FTS/JSON/MD exports verified. |

> **Dependency Note:** Stage 6.1 (core ONNX Runtime wrapper in `docintel-ai`) is a lightweight prerequisite for `4.1.1`; we will execute `6.1.1` immediately before `4.1.1` (or bring `docintel-ai` core runtime online first) so `docintel-ocr` uses the real production ONNX Runtime from day one with zero mocks.

---

## 7. Stage 5 — Document Reconstruction

| ID | Phase & Subphase Objective | REQ Coverage | Deps | Agents | Cx | Time (Exp/Max) | Tokens (Exp/Max) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `5.1.1` | Canonical `DocumentIr` builder & provenance tagging | `REQ-REC-001` | Stage 2, 4 | Rust, OCR | 4 | 16m / 24m | 22k / 29k | IR schema serialization + `Recovered` vs `Inferred` provenance tests >=95% cov. |
| `5.2.1` | Semantic text block, paragraph, heading & list reconstruction | `REQ-REC-002` | `5.1.1` | Rust, OCR | 4 | 18m / 26m | 24k / 31k | Heading/paragraph/list hierarchy accuracy verified on corpus. |
| `5.3.1` | Font metrics, typography, bold/italic & `OFL-1.1` fallback fonts | `REQ-REC-003` | `5.2.1` | PDF, Rust | 3 | 15m / 22m | 20k / 26k | Style estimation & fallback font embedding verified. |
| `5.4.1` | Embedded images, figures, tables & diagrams preservation | `REQ-REC-004` | `5.2.1`, `4.5.1` | Rust, PDF | 4 | 18m / 26m | 24k / 31k | Cropped figures & structured tables preserved without clipping. |
| `5.5.1` | Page geometry, margins, columns & spatial layout solver | `REQ-REC-005` | `5.3.1`, `5.4.1` | Rust, PDF | 4 | 18m / 26m | 25k / 33k | Spatial overlap & multi-column flow validated. |
| `5.6.1` | Pure-Rust DOCX (OOXML) & reconstructed PDF emitters | `REQ-REC-006` | `5.5.1` | PDF, Rust, QA | 5 | 22m / 30m | 30k / 39k | Exported `.docx` & `.pdf` pass strict OOXML/PDF validators & visual render checks. |
| `5.7.1` | Original-vs-reconstructed diff validator & report | `REQ-REC-007` | `5.6.1` | QA, UI, Rust | 4 | 16m / 24m | 22k / 29k | Automated visual/text diff highlights inferred/low-confidence spans. |

---

## 8. Stage 6 — Local AI and Model Management

| ID | Phase & Subphase Objective | REQ Coverage | Deps | Agents | Cx | Time (Exp/Max) | Tokens (Exp/Max) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `6.1.1` | ONNX Runtime (`ort`) integration in `docintel-ai` | `REQ-AI-001` | Stage 1 | OCR/AI, Rust | 4 | 18m / 26m | 25k / 33k | Real tensor inference smoke & memory-pool tests pass offline. |
| `6.2.1` | Dynamic hardware capability detection (CPU/RAM/GPU/NPU) | `REQ-AI-002` | `6.1.1` | Perf, Plat, AI | 3 | 14m / 20m | 19k / 25k | Accurate tier classification (A/B/C) across OS probes. |
| `6.3.1` | Hardware EPs (CoreML, XNNPACK, DirectML) & CPU auto-fallback | `REQ-AI-003`, `REQ-PERF-003` | `6.2.1` | AI, Perf, Plat | 5 | 22m / 30m | 30k / 39k | EP parity tests pass; broken/slower EP falls back cleanly to CPU. |
| `6.4.1` | Adaptive model selection (`tiny`/`standard`/`accurate`) | `REQ-AI-004` | `6.2.1` | AI, Perf | 3 | 12m / 18m | 16k / 21k | Low-RAM profile auto-selects `tiny` tier and respects RSS budget. |
| `6.5.1` | `docintel-models`: offline import & opt-in verified downloads | `REQ-AI-005` | `1.5.1` | Rust, Sec, UI | 4 | 18m / 26m | 24k / 31k | Local file import works 100% offline; resumable HTTPS download works opt-in. |
| `6.6.1` | Ed25519 signature + SHA-256 verification, versioning & rollback | `REQ-AI-006`, `REQ-SEC-005` | `6.5.1` | Sec, Rust | 4 | 16m / 24m | 22k / 29k | Tampered/corrupt model rejected & rolled back atomically. |
| `6.7.1` | Local document summarization & classification | `REQ-AI-007`, `REQ-SEC-002` | `6.3.1`, `6.6.1` | AI, QA | 4 | 18m / 26m | 24k / 31k | 100% offline summarization/classification validated on test corpus. |
| `6.8.1` | Local key-value extraction & offline translation extension API | `REQ-AI-008` | `6.7.1` | AI, Arch | 4 | 16m / 24m | 22k / 29k | Extension contract + local extraction/translation tests pass offline. |

---

## 9. Stage 7 — Advanced User Experience

| ID | Phase & Subphase Objective | REQ Coverage | Deps | Agents | Cx | Time (Exp/Max) | Tokens (Exp/Max) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `7.1.1` | Document library, FTS5 local search, tags & workspace management | `REQ-UX-001` | Stage 1, 2 | UI, Rust | 3 | 16m / 24m | 22k / 29k | Import, tag, FTS5 search & delete verified E2E. |
| `7.2.1` | Advanced PDF editor UI (page ops, annotations, metadata) | `REQ-UX-002`, `REQ-PDF-004..006` | Stage 2 | UI, PDF | 4 | 20m / 28m | 27k / 35k | Zero inert controls; full edit→save→reload E2E pass. |
| `7.3.1` | Interactive before-and-after comparison (split/sync zoom) | `REQ-UX-003` | Stage 3, 5 | UI | 3 | 15m / 22m | 20k / 26k | Smooth split-slider & side-by-side comparison widget tests pass. |
| `7.4.1` | Processing inspector & OCR/reconstruction confidence overlays | `REQ-UX-004` | Stage 4, 5 | UI, OCR | 4 | 18m / 26m | 24k / 31k | Bounding boxes, reading order & uncertainty highlights align accurately. |
| `7.5.1` | Batch workflow queue UI (progress, pause/resume, cancel) | `REQ-UX-005` | Stage 1.6, 3, 4 | UI, Rust | 3 | 16m / 24m | 22k / 29k | Multi-file batch cancellation & resume E2E tests pass. |
| `7.6.1` | Adaptive desktop & mobile UX polish (drag-drop, menus, touch) | `REQ-UX-006`, `REQ-PLAT-006` | `7.1.1..7.5.1` | UI, Plat | 3 | 16m / 24m | 22k / 29k | Mobile/tablet/desktop viewport golden tests pass. |
| `7.7.1` | Accessibility (semantics, screen reader, keyboard shortcuts) | `REQ-UX-007` | `7.6.1` | UI, QA | 3 | 14m / 20m | 19k / 25k | Flutter accessibility guidelines & shortcut tests pass. |
| `7.8.1` | Persistent settings, privacy/offline lock & theme preferences | `REQ-UX-008`, `REQ-SEC-003` | `7.1.1` | UI, Rust | 2 | 12m / 18m | 16k / 21k | Settings persist across app restart; offline-lock blocks all downloads. |

---

## 10. Stage 8 — Performance, Security and Reliability

| ID | Phase & Subphase Objective | REQ Coverage | Deps | Agents | Cx | Time (Exp/Max) | Tokens (Exp/Max) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `8.1.1` | CPU & memory profiling (`criterion`, heap/RSS benchmarks) | `REQ-PERF-002`, `REQ-PERF-005` | Stage 2–7 | Perf, Rust | 4 | 18m / 26m | 24k / 31k | Before/after benchmarks recorded in `PERFORMANCE.md`; within Tier budgets. |
| `8.2.1` | GPU/NPU EP optimization & ORT operator pruning | `REQ-PERF-003` | `8.1.1` | Perf, AI | 4 | 18m / 26m | 24k / 31k | Verified EP latency/binary savings with zero accuracy regression. |
| `8.3.1` | Battery & thermal throttling validation | `REQ-PERF-004` | `8.1.1` | Perf, Plat | 3 | 14m / 20m | 19k / 25k | Thermal backoff & checkpoint pause verified under simulated stress. |
| `8.4.1` | Concurrent processing & memory-pressure stress testing | `REQ-PERF-001` | `8.1.1` | Perf, QA | 4 | 16m / 24m | 22k / 29k | 100+ page batch under Tier A RSS cap completes with zero OOM. |
| `8.5.1` | Security & threat-model validation (fuzzing, malicious corpus) | `REQ-SEC-004..007` | Stage 2–7 | Sec, QA | 4 | 18m / 26m | 25k / 33k | Malicious PDF/ZIP/image corpus & log-redaction audit pass 100%. |
| `8.6.1` | Automated offline network-isolation verification test | `REQ-SEC-001`, `REQ-SEC-002`, `REQ-SEC-008` | `8.5.1` | Sec, DevOps, QA | 3 | 14m / 20m | 19k / 25k | Full E2E pipeline passes inside `unshare -n` / zero-egress sandbox with 0 sockets. |
| `8.7.1` | Crash recovery, corrupt-file handling & atomic write tests | `REQ-PERF-006` | `8.4.1` | Rust, QA | 3 | 14m / 20m | 19k / 25k | Interrupted batch resumes cleanly; corrupt inputs never corrupt DB. |
| `8.8.1` | Cross-platform regression test suite | `REQ-QA-001..004` | `8.1.1..8.7.1` | QA, Plat | 4 | 18m / 26m | 24k / 31k | Full regression suite passes; >=95% coverage on critical logic verified. |

---

## 11. Stage 9 — GitHub Actions and Release Engineering

| ID | Phase & Subphase Objective | REQ Coverage | Deps | Agents | Cx | Time (Exp/Max) | Tokens (Exp/Max) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `9.1.1` | Core CI pipeline (Rust + Flutter lint, format, unit/integration tests) | `REQ-REL-001` | Stage 1 (iterated in 9) | DevOps, QA | 3 | 14m / 20m | 19k / 25k | Green CI workflow on push/PR across Linux/Windows/macOS. |
| `9.2.1` | Standalone per-platform build pipelines (`all` or selected targets) | `REQ-REL-002`, `REQ-REL-003` | `9.1.1` | DevOps, Plat | 4 | 20m / 28m | 27k / 35k | Separate Android/iOS/Windows/Linux/macOS artifacts; zero nested ZIPs. |
| `9.3.1` | Automated quality & coverage gates (`cargo-llvm-cov`, offline test) | `REQ-REL-001`, `REQ-QA-002` | `9.1.1`, `8.6.1` | DevOps, QA | 3 | 14m / 20m | 19k / 25k | Coverage & offline-isolation jobs gate PR merges. |
| `9.4.1` | Dependency, license & SBOM auditing (`cargo-deny`, CycloneDX) | `REQ-REL-004` | `9.1.1` | DevOps, Sec | 3 | 14m / 20m | 19k / 25k | Automated SBOM & license notice verification artifacts uploaded. |
| `9.5.1` | Platform signing, notarization & packaging workflows | `REQ-REL-005` | `9.2.1` | DevOps, Plat, Sec | 4 | 18m / 26m | 24k / 31k | Secret-gated signing + unsigned fallback clearly documented & tested. |
| `9.6.1` | GitHub Release automation (semver tags + SHA-256 checksums) | `REQ-REL-006` | `9.5.1` | DevOps | 3 | 14m / 20m | 19k / 25k | Tag push publishes standalone platform artifacts + `SHA256SUMS.txt`. |
| `9.7.1` | Artifact checksum verification & clean-environment install testing | `REQ-REL-006` | `9.6.1` | QA, DevOps | 3 | 14m / 20m | 19k / 25k | Downloaded standalone artifacts verified & smoke-tested. |

---

## 12. Stage 10 — Production Readiness

| ID | Phase & Subphase Objective | REQ Coverage | Deps | Agents | Cx | Time (Exp/Max) | Tokens (Exp/Max) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `10.1.1` | Full 87-requirement traceability audit (`REQUIREMENTS.md`) | All 87 `REQ-*` | Stage 1–9 | Req, Rev | 3 | 14m / 20m | 19k / 25k | 100% of 87 `REQ-*` linked to passing test evidence. |
| `10.2.1` | Independent architecture & code review | `REQ-QA-005` | `10.1.1` | Rev, Arch | 4 | 16m / 24m | 22k / 29k | Zero unresolved critical/high review findings. |
| `10.3.1` | Full 5-platform compatibility matrix sign-off | `REQ-PLAT-001..006` | Stage 9 | Plat, QA | 3 | 14m / 20m | 19k / 25k | Verified matrix across Android, iOS, Windows, Linux, macOS. |
| `10.4.1` | End-to-end functional acceptance on 10-category corpus | `REQ-QA-003`, `REQ-QA-004` | `10.3.1` | QA | 4 | 18m / 26m | 24k / 31k | All 10 corpus categories pass output validity & accuracy criteria. |
| `10.5.1` | Final security, privacy & zero-egress audit | `REQ-SEC-001..008` | `10.4.1` | Sec, Rev | 3 | 14m / 20m | 19k / 25k | Zero document egress, signed models, zero high/critical CVEs. |
| `10.6.1` | Performance & reliability acceptance sign-off | `REQ-PERF-001..006` | `10.4.1` | Perf, Rev | 3 | 14m / 20m | 19k / 25k | All Tier A/B/C latency, RSS & crash-recovery budgets met. |
| `10.7.1` | Documentation, onboarding & `THIRD_PARTY_NOTICES.md` review | `REQ-GOV-001` | `10.6.1` | Docs, Rev | 2 | 12m / 18m | 16k / 21k | All 20 docs accurate, links valid, SBOM/notices complete. |
| `10.8.1` | Release Candidate (`v1.0.0-rc.1`) & final production approval | All `REQ-*` | `10.1.1..10.7.1` | Arch, DevOps, Rev | 3 | 14m / 20m | 19k / 25k | Signed/verified RC artifacts published & final sign-off delivered. |

---

## 13. Stage-Level Rollup Summary

| Stage | Subphases | Expected Active AI Time | Max Hard-Cap Time | Expected Tokens (Est.) | Max Hard-Cap Tokens (Est.) |
|---|---:|---|---|---|---:|
| **Stage 0** (Audit & Foundation) | 14 | ~95 min | ~157 min | ~176k | ~230k |
| **Stage 1** (App Foundation) | 11 | ~173 min | ~252 min | ~241k | ~315k |
| **Stage 2** (PDF Engine) | 8 | ~134 min | ~193 min | ~183k | ~239k |
| **Stage 3** (Image Restoration) | 8 | ~126 min | ~184 min | ~172k | ~226k |
| **Stage 4** (OCR & Intelligence) | 8 | ~151 min | ~216 min | ~205k | ~268k |
| **Stage 5** (Reconstruction) | 7 | ~123 min | ~178 min | ~167k | ~218k |
| **Stage 6** (Local AI & Models) | 8 | ~134 min | ~194 min | ~182k | ~238k |
| **Stage 7** (Advanced UX) | 8 | ~127 min | ~186 min | ~172k | ~226k |
| **Stage 8** (Perf, Sec & Reliability) | 8 | ~130 min | ~188 min | ~176k | ~230k |
| **Stage 9** (CI/CD & Release) | 7 | ~108 min | ~154 min | ~146k | ~191k |
| **Stage 10** (Production Readiness) | 8 | ~116 min | ~168 min | ~157k | ~206k |
| **TOTAL (Stages 0–10)** | **95** | **~1,417 min (~23.6 h)** | **~2,070 min (~34.5 h)** | **~1.98M** | **~2.59M** |

> Individual subphase budgets will be recalibrated using actual historical consumption recorded in `PROJECT_STATUS.md` as each stage progresses.


---

## 14. v2 Production Hardening & UX Modernization Roadmap (Stages `v2-0` → `v2-7`)

Derived from the **Stage `v2-0` Multi-Agent Audit** (live 351-page scanned PDF desktop testing + Rust FFI gap audit + Flutter UI/UX audit + 5-platform native bundling & security audit). All 95 v1.0 subphases (`0.1.1`..`10.8.1`) remain `APPROVED`; the `15` v2 subphases below close every P0/P1/P2 end-to-end product, UX, performance, and cross-platform bundling gap strictly **one approved subphase at a time**.

| ID | Stage & Phase | Subphase Objective | Deps | Agents | Cx | Time (Best / Exp / Max) | Tokens (Exp / Max Est.) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `v2-0.1.1` | `v2-0` / `v2-0.1` | Governance, Antigravity environment & v2 tracker/roadmap alignment (`AGENT_GUIDE.md`, `GEMINI.md`, `ROADMAP.md`, `PROJECT_STATUS.md`, `TODO.md`, `CHANGELOG.md`) | Stage `v2-0` Audit | Arch, Docs | 2 | 8m / 12m / 16m | 14k / 19k | `Research & Requirements Analyst` role aligned, 8-col v2 tracker in `PROJECT_STATUS.md` preserving v1 history, `0` broken links, `87/87` traceability green. |
| `v2-1.1.1` | `v2-1` / `v2-1.1` | Fix scanned-PDF Inspector false handwriting (`api.rs`, `handwriting.rs`) + explicit scanned-page status | `v2-0.1.1` | Rust, OCR, QA | 3 | 12m / 16m / 22m | 19k / 25k | Full-page `Figure` never triggers false handwriting; scanned PDF pages report `"Scanned page — OCR pending"` with automated regression test. |
| `v2-1.2.1` | `v2-1` / `v2-1.2` | Eliminate full-PDF memory duplication & `O(N)` 351x PDFium re-opens + `DeviceTier` limits & `TileCache` sizing | `v2-1.1.1` | PDF, Perf, Rust | 4 | 16m / 22m / 30m | 24k / 32k | Single-pass `extract_document_text`, cached/pooled `PdfDocument` handle, zero double `fs::read`/`lopdf` parse, Tier-accurate `TileCache` & desktop page limit; before/after benchmark logged. |
| `v2-1.3.1` | `v2-1` / `v2-1.3` | Fix native window titles (`DocIntel`), shell `AppBar`/chrome stacking, Library chips/deduplication/search `pageIndex`/image viewer & Export save-path picker | `v2-1.1.1` | UI, Plat, QA | 3 | 14m / 20m / 28m | 22k / 29k | Native window titles `DocIntel`, zero stacked `Library` header in Viewer, `pickExportSavePath()` used for Export/Extract, search hits jump to `pageIndex`, delete confirmations, image docs open cleanly. |
| `v2-2.1.1` | `v2-2` / `v2-2.1` | Bridge `docintel-models` ↔ `docintel-ocr::LocalOcrModelRegistry` + expose OCR, streaming full-doc OCR, searchable PDF & FTS5 re-indexing over `docintel-ffi` | `v2-1.2.1` | OCR, Rust, QA | 4 | 18m / 24m / 32m | 26k / 34k | `get_ocr_engine_status`, `ocr_pdf_page`, `stream_ocr_library_document`, `export_searchable_pdf` live over FFI; `ocr_fts` updates per OCR'd page with semantic tests. |
| `v2-2.2.1` | `v2-2` / `v2-2.2` | Wire Run OCR, live progress/cancel, searchable PDF export & accurate `indexed / pending OCR` UI into Library & Viewer | `v2-2.1.1`, `v2-1.3.1` | UI, OCR, QA | 3 | 14m / 20m / 26m | 22k / 28k | Users can OCR current page or full document from Viewer/Library with live progress, cancel, searchable PDF export, and accurate `X / N indexed` badge. |
| `v2-3.1.1` | `v2-3` / `v2-3.1` | Expose hardware/EP capability probe & streaming model download progress in FFI; redesign `ModelsScreen` onboarding | `v2-2.1.1` | AI, UI, Sec | 3 | 14m / 20m / 26m | 22k / 28k | `ModelsScreen` displays live DeviceTier/EP readiness, curated starter packs, streaming download progress, and auto-hashed local `.onnx` import w/ kind selector. |
| `v2-3.2.1` | `v2-3` / `v2-3.2` | Expose PDF-page restoration preview + perspective/Sauvola tuning over FFI & build unified **Scan Restoration Studio** (Viewer/Library/Batch) | `v2-1.3.1` | Img, Rust, UI | 4 | 16m / 22m / 30m | 24k / 31k | Users can restore standalone scans or scanned PDF pages with auto-updating Before/After split preview, perspective/Sauvola/sharpen controls, and configurable output/re-import. |
| `v2-4.1.1` | `v2-4` / `v2-4.1` | Expose `docintel-reconstruct` (DOCX, reconstructed PDF, Markdown, diff report) over FFI & add Viewer **Reconstruct & Diff** tab | `v2-2.1.1` | PDF, Rust, UI | 4 | 16m / 22m / 30m | 24k / 31k | Users can reconstruct PDF/OCR'd docs to schema-valid `.docx`/PDF/Markdown and inspect visual/text/provenance diff in Viewer. |
| `v2-4.2.1` | `v2-4` / `v2-4.2` | Expose `docintel-ai` (summarize, classify, KV extract, translate) + PDF merge/split over FFI & add Viewer **Local AI** tab | `v2-4.1.1` | AI, UI, QA | 3 | 14m / 20m / 26m | 22k / 28k | Offline summary, genre tags, structured KV table, glossary translation, and PDF merge/split working end-to-end in UI with tests. |
| `v2-5.1.1` | `v2-5` / `v2-5.1` | Viewer UX modernization: single-row grouped toolbar, editable `[Page]/N` jump, Fit Width/Page, in-doc `Ctrl+F`, compact rail & macOS `Cmd` shortcuts | `v2-4.2.1` | UI, QA | 3 | 14m / 18m / 24m | 20k / 26k | Single-row grouped Viewer toolbar at 1280px+, direct page jump, in-doc search, compact rail in Viewer, full keyboard & accessibility tests. |
| `v2-5.2.1` | `v2-5` / `v2-5.2` | Library responsive multi-column grid + thumbnails, typography/tabular numerals & expanded `SettingsScreen` (storage/cache, EP pref, OCR/export defaults, privacy status) | `v2-5.1.1` | UI, Perf, Sec | 3 | 14m / 18m / 24m | 20k / 26k | `AdaptiveLayout.gridColumns` active, document cover thumbnails, tabular numerals, real cache stats/clear & hardware/OCR settings persisted. |
| `v2-6.1.1` | `v2-6` / `v2-6.1` | Fix macOS `Contents/Frameworks/` & iOS `Frameworks/` runtime discovery (`docintel-pdf`, `docintel-ai`, `docintel_ffi_service.dart`) + Xcode `libdocintel_ffi.a` / `pdfium.framework` embedding | `v2-1.2.1` | Plat, Rust, DevOps | 4 | 16m / 22m / 30m | 24k / 31k | Executable-relative `Frameworks/` lookup works outside repo CWD; iOS & macOS bundles embed & verify FFI + PDFium. |
| `v2-6.2.1` | `v2-6` / `v2-6.2` | Android ABI/lockfile parity, pin Linux/macOS ORT binary SHA-256s, expand `deny.toml`, enforce ORT sidecar CI checks, sandbox/download ADR & `1.0.0` version alignment | `v2-6.1.1` | Sec, DevOps, Plat | 3 | 14m / 20m / 26m | 22k / 28k | All 5 CI packaging jobs verify ORT sidecars + `--build-name`/`--build-number`, `deny.toml` restricts low-level net crates, ADR recorded, `1.0.0` manifests aligned. |
| `v2-7.1.1` | `v2-7` / `v2-7.1` | Final Independent Architecture Review, large scanned-PDF RSS & latency benchmarks, full 5-platform CI green verification & `v1.0.0` GA sign-off | `v2-5.2.1`, `v2-6.2.1` | Rev, Perf, QA, DevOps | 3 | 14m / 20m / 26m | 20k / 26k | Zero BLOCKER/HIGH findings, all Tier A/B/C budgets green, 100% Rust/Flutter/CI tests passing, `v1.0.0` GA ready. |

### v2 Rollup Summary (`Stages v2-0` → `v2-7`)

| Metric | Total (`15` Subphases) |
|---|---|
| **Expected Active Engineering Time** | `~296 min (~4.9 h)` |
| **Conservative Maximum Time** | `~396 min (~6.6 h)` |
| **Expected Total Tokens (Est.)** | `~325k (est.)` |
| **Maximum Hard-Cap Tokens (Est.)** | `~425k (est.)` |


---

## 15. `v1.1` Enhancements & Visual UX Modernization Roadmap (`Stages v1.1-0` → `v1.1-4`)

Derived after `v1.0.0` GA sign-off (`7e6702c`, `0.1.1`..`10.8.1` & `v2-0.1.1`..`v2-7.1.1` all `APPROVED`) to deliver functional desktop integrations, permanent PII redaction, structured CSV/XLSX table exports, batch OCR scheduling, live EP micro-benchmarking, and poster-grade visual polish strictly **one approved subphase at a time**.

| ID | Stage & Phase | Subphase Objective | Deps | Agents | Cx | Time (Best / Exp / Max) | Tokens (Exp / Max Est.) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `v1.1-0.1.1` | `v1.1-0` / `v1.1-0.1` | Create `v1.1` technical roadmap & tracker (`ROADMAP.md`, `PROJECT_STATUS.md`, `TODO.md`, `CHANGELOG.md`) + fix `BatchRestorationController.removeFileAt` immediate preview texture dispose | `v2-7.1.1` | Arch, UI, QA | 2 | 10m / 14m / 18m | 16k / 21k | `10` `v1.1` subphases tracked in `PROJECT_STATUS.md`, `removeFileAt` disposes removed selection `ui.Image` textures immediately with test, `0` broken links & `87/87` traceability green. |
| `v1.1-1.1.1` | `v1.1-1` / `v1.1-1.1` | Native OS File Drag-and-Drop platform senders (`app/windows/runner/flutter_window.cpp`, `app/linux/runner/my_application.cc`, `app/macos/Runner/MainFlutterWindow.swift`) wired to `dev.docintel/file_drop` (`DesktopFileDropBridge`) | `v1.1-0.1.1` | Plat, UI, QA | 4 | 16m / 22m / 30m | 24k / 31k | Windows `WM_DROPFILES`, Linux GTK `drag-data-received`, and macOS `NSDraggingDestination` emit validated local paths over `dev.docintel/file_drop`; DropZone & runner contract tests pass. |
| `v1.1-1.2.1` | `v1.1-1` / `v1.1-1.2` | OS "Open With DocIntel" file associations (`Info.plist`, Inno `.iss`, `docintel.desktop`) + CLI/OS file deep-link open straight into `DocumentViewerScreen` (`main.dart`, `app_router.dart`) | `v1.1-1.1.1` | Plat, UI, DevOps | 3 | 14m / 20m / 26m | 22k / 28k | Passing a local PDF/image path via CLI args or macOS `application(_:open:)` imports/opens directly in `DocumentViewerScreen`; `.iss`/`.desktop`/`Info.plist` MIME/extension entries verified in `verify_platform_matrix.py`. |
| `v1.1-2.1.1` | `v1.1-2` / `v1.1-2.1` | True permanent PDF PII black-box redaction (`docintel-pdf` content-operator stripping + opaque burn-in + `apply_pdf_redactions` FFI) & Viewer Redact Brush tool | `v1.1-0.1.1` | PDF, Sec, UI | 4 | 18m / 24m / 32m | 26k / 34k | Redacted regions burn black pixels + strip underlying PDF text operators; PDFium text extraction confirms `0` leaked characters; Viewer Redact tool & confirmation save cleanly. |
| `v1.1-2.2.1` | `v1.1-2` / `v1.1-2.2` | Structured Table CSV / TSV / XLSX export (`docintel-reconstruct` + `docintel-ffi`) & Multi-Document Batch OCR Queue in `LibraryScreen` via `BoundedJobScheduler` | `v1.1-0.1.1` | Rust, OCR, UI | 4 | 16m / 22m / 30m | 24k / 31k | Normalized/merged tables export valid CSV/TSV/OOXML `.xlsx` offline; `LibraryScreen` runs cancellable multi-doc OCR queue updating FTS5 incrementally. |
| `v1.1-2.3.1` | `v1.1-2` / `v1.1-2.3` | Live 1-Second Hardware EP Micro-Benchmark (`run_ep_micro_benchmark` FFI via `EpWarmupSpec`) + one-click latency/speedup/drift readout card in `SettingsScreen` | `v1.1-0.1.1` | AI, Rust, UI | 3 | 12m / 16m / 22m | 19k / 25k | `SettingsScreen` runs offline CPU vs. host accelerator micro-benchmark under ~1s and renders latency, speedup ratio, and numerical parity cleanly with tests. |
| `v1.1-3.1.1` | `v1.1-3` / `v1.1-3.1` | Library poster cards (`16:10`/`3:4` high-DPI thumbnails, hover elevation, `Indexed`/`OCR Pending`/`Sealed` pills), multi-select batch action bar & 3-step **Zero-Egress Quickstart** empty states (`LibraryScreen`, `ModelsScreen`) | `v1.1-2.2.1` | UI, Perf, QA | 4 | 16m / 22m / 30m | 24k / 31k | Poster thumbnails scale by `devicePixelRatio`, multi-select bar performs batch Merge/OCR/Export/Delete, empty states show 3-step Zero-Egress Quickstart cleanly at desktop/mobile widths. |
| `v1.1-3.2.1` | `v1.1-3` / `v1.1-3.2` | Unified Viewer Right-Pane Icon-Rail Drawer (`Inspector`, `OCR`, `Reconstruct & Diff`, `Local AI & Split`) + **Split-Screen Side-by-Side Diff Canvas** (`SynchronizedComparisonView` + synchronized hover highlight) | `v1.1-2.1.1` | UI, PDF, QA | 4 | 16m / 22m / 30m | 24k / 31k | Icon-rail drawer consolidates Viewer panels smoothly; Split-Screen Reconstruct Diff renders side-by-side canvases with synced hover/focus highlight and zero overflow. |
| `v1.1-3.3.1` | `v1.1-3` / `v1.1-3.3` | Theme Accent Palettes (`Slate Indigo`, `Emerald Privacy`, `Warm Paper Sepia` Reader Mode) persisted in SQLite (`AppTheme`, `AppSettingsController`, `SettingsScreen`, `DocumentViewerScreen`) + WCAG contrast tests | `v1.1-0.1.1` | UI, Sec, QA | 3 | 14m / 18m / 24m | 20k / 26k | All 3 palettes + Warm Paper Sepia reader mode toggle live across dark/light themes, persist across simulated restart, and pass Flutter `textContrastGuideline`. |
| `v1.1-4.1.1` | `v1.1-4` / `v1.1-4.1` | Independent Architecture, Security & WCAG Review + `1.1.0` manifest/SBOM alignment, regression benchmarks & `v1.1.0` sign-off | `v1.1-1.2.1`, `v1.1-2.3.1`, `v1.1-3.1.1`, `v1.1-3.2.1`, `v1.1-3.3.1` | Rev, Perf, DevOps | 3 | 14m / 20m / 26m | 20k / 26k | Zero BLOCKER/HIGH findings, all Rust/Flutter/SBOM/matrix/link checks pass at `1.1.0`, clean-env native FFI verified, ready for `v1.1.0`. |

### `v1.1` Rollup Summary (`Stages v1.1-0` → `v1.1-4`)

| Metric | Total (`10` Subphases) |
|---|---|
| **Expected Active Engineering Time** | `~200 min (~3.3 h)` |
| **Conservative Maximum Time** | `~272 min (~4.5 h)` |
| **Expected Total Tokens (Est.)** | `~217k (est.)` |
| **Maximum Hard-Cap Tokens (Est.)** | `~283k (est.)` |


---

## 16. `v1.2` Universal Local OCR, Searchable PDF Generation & Batch Processing Engine Roadmap (`Stages v1.2-0` → `v1.2-4`)

Derived from the full Rust & Flutter gap audit ([docs/audit/v1.2-universal-ocr-gap-analysis.md](docs/audit/v1.2-universal-ocr-gap-analysis.md)) after `v1.1.0` GA (`2572dde`) to deliver universal offline OCR across PDFs, single/selected pages, single/multiple images, multi-page TIFFs, BMPs, and mixed folders with genuine searchable PDF generation, bounded memory streaming, persistent batch orchestration, and a dedicated `OCR & Convert` + Batch Processing Centre UI strictly **one approved subphase at a time**.

| ID | Stage & Phase | Subphase Objective | Deps | Agents | Cx | Time (Best / Exp / Max) | Tokens (Exp / Max Est.) | Acceptance Criteria |
|---|---|---|---|---|---:|---|---|---|
| `v1.2-0.1.1` | `v1.2-0` / `v1.2-0.1` | Comprehensive Rust & Flutter OCR/PDF/Batch/UI audit, Root-Cause Report ([v1.2-universal-ocr-gap-analysis.md](docs/audit/v1.2-universal-ocr-gap-analysis.md)), and `v1.2` `11`-subphase roadmap & tracker (`ROADMAP.md`, `PROJECT_STATUS.md`, `TODO.md`, `CHANGELOG.md`) | `v1.1-4.1.1` | Arch, OCR, UI | 2 | 12m / 16m / 22m | 18k / 24k | Line-cited root-cause report published, all `11` `v1.2` subphases tracked with budgets & dependencies, `verify_platform_matrix.py` (`5/5`), `verify_requirements_traceability.py` (`87/87`), and `0` broken tracked `.md` links. |
| `v1.2-1.1.1` | `v1.2-1` / `v1.2-1.1` | **Repair & Harden Searchable PDF Generator (`docintel-pdf`):** collision-free font names (`/DocIntelOcrF1`, `/DocIntelOcrU*`), >254 unique Unicode glyph support (multi-plane Type3 / CID Identity-H ToUnicode CMap + WinAnsi `0x80..=0x9F`), `/Rotate` & inherited `/MediaBox` coordinate transforms, and compressed (`FlateDecode`/`DCTDecode`) streaming raster PDF assembly | `v1.2-0.1.1` | PDF, Sec, QA | 4 | 18m / 24m / 32m | 26k / 34k | Hybrid PDF `/F1`/`/F3` text remains uncorrupted; >300 unique CJK/Unicode glyphs extract losslessly via PDFium; rotated (`90°`/`180°`/`270°`) PDFs align invisible text accurately; compressed image->PDF is >= 5x smaller than raw RGB8; source PDFs untouched. |
| `v1.2-1.2.1` | `v1.2-1` / `v1.2-1.2` | **Universal Input Importer & Photo-Safe OCR Preprocessing (`docintel-image`):** enable `BMP` (`Cargo.toml` + `ImageFormatKind` + decode/encode), multi-page TIFF frame decoder (`decode_image_frames`), `90°/180°/270°` coarse orientation detection, and photo-safe `OcrPreprocessConfig` (deskew, denoise, shadow/background norm, contrast, adaptive threshold preserving color photos/diagrams) | `v1.2-0.1.1` | Img, Perf, QA | 4 | 16m / 22m / 30m | 24k / 31k | BMP & multi-page TIFF decode/validate under `ResourceLimits`; `90°/180°/270°` orientation & deskew tests pass; photo-safe OCR preprocessing improves degraded scan legibility without washing out embedded color photo regions. |
| `v1.2-1.3.1` | `v1.2-1` / `v1.2-1.3` | **Repair, Optimize & Cache OCR Inference Engine (`docintel-ocr`, `docintel-storage`, `ocr_bridge.rs`):** wire `cls_session` 180° line flip in `PaddleOcrEngine`, width-bucketed mini-batching in `prepare_rec_batch_tensor`, process-wide `OcrEngineCache` (load ONNX sessions once & reuse across calls/batch docs), SQLite `SHA-256` content-hash OCR page cache, and expanded language catalog + script detection | `v1.2-1.2.1` | OCR, AI, Rust | 4 | 18m / 25m / 34m | 28k / 36k | `cls_session` flips inverted lines; width-bucketed mini-batching bounds tensor memory; repeated OCR calls reuse cached ORT sessions (`0` redundant reloads) and hit SQLite content-hash cache deterministically. |
| `v1.2-2.1.1` | `v1.2-2` / `v1.2-2.1` | **Single-Image, Multi-Image & Multi-Page TIFF OCR -> Searchable PDF & Multi-Format Export (`docintel-core`, `docintel-ffi`):** unified `UniversalOcrService` supporting single image, multi-image (individual or ordered combined PDF), multi-page TIFF, multi-format outputs (`Searchable PDF`, `TXT`, `DOCX`, `JSON`, `CSV`, extracted figures), and `OutputValidator` (PDFium reopen + text/coord/order verification) | `v1.2-1.1.1`, `v1.2-1.3.1` | Rust, OCR, PDF | 4 | 16m / 22m / 30m | 24k / 31k | Single PNG, multiple JPGs (individual & combined), BMP, WebP, and multi-page TIFF run real local OCR, produce PDFium-verified searchable PDFs + TXT/DOCX/JSON/CSV/figures, and leave originals byte-identical. |
| `v1.2-2.2.1` | `v1.2-2` / `v1.2-2.2` | **Full PDF, Single-Page & Selected-Pages Streaming OCR -> Searchable PDF (`docintel-core`, `docintel-ffi`):** smart digital-vs-scanned page detection (`skip_existing_text` / `force_ocr`), disk-backed intermediate page result staging (never loading all pages into RAM), streaming cancellable/pausable `stream_export_searchable_pdf` for single page, selected pages, and 100s–1,000s-page PDFs | `v1.2-2.1.1` | PDF, Rust, Perf | 4 | 18m / 24m / 32m | 26k / 34k | Single-page, selected-pages, and 200+ page PDFs stream through disk-backed staging within Tier A RSS cap, preserve original page order/dimensions/existing text, and validate cleanly via PDFium. |
| `v1.2-2.3.1` | `v1.2-2` / `v1.2-2.3` | **Persistent Mixed-Batch OCR Orchestrator & Crash Recovery (`docintel-storage`, `docintel-core`, `docintel-ffi`):** SQLite persistent batch queue tables (PDFs + images + recursive folder scan), independent per-document failure isolation, dynamic worker allocation (removing `doc_exec_mutex`), persistent user pause/resume/cancel, retry failed, remove queued, throughput/ETA telemetry, and restart recovery | `v1.2-2.2.1` | Rust, Sec, QA | 4 | 18m / 25m / 34m | 28k / 36k | Mixed PDF/image/folder batch persists across simulated crash/restart; 1 corrupt document fails independently without halting remaining items; pause/resume/cancel/retry/remove and throughput/ETA FFI tests pass. |
| `v1.2-3.1.1` | `v1.2-3` / `v1.2-3.1` | **Primary `OCR & Convert` Workspace & Platform Folder/Drop Bridges (`app/lib/core/`, `app/lib/features/ocr/`):** add `OCR & Convert` primary navigation item (`AppDestination`, `app_router.dart`, `adaptive_scaffold.dart` + `Ctrl/Cmd+5`), `FilePickerService.pickFolder`, folder drag-and-drop in `AdaptiveDocumentDropZone`, fix `AppSettingsStore` models-dir mismatch & `ModelsController` OCR status refresh, and build `OcrConvertScreen` (OCR PDF, Single Page, Single/Multi Image, Create Searchable PDF, preprocessing/language controls, recognized text preview & original-vs-processed comparison) | `v1.2-2.2.1` | UI, Plat, QA | 4 | 18m / 25m / 34m | 28k / 36k | `OCR & Convert` tab & shortcuts work across mobile/tablet/desktop; folder picker & folder drop work; models-dir & OCR readiness bugs fixed; `OcrConvertScreen` widget & WCAG contrast tests pass with zero overflow. |
| `v1.2-3.2.1` | `v1.2-3` / `v1.2-3.2` | **Dedicated Batch Processing Centre UI (`app/lib/features/ocr/`):** full Batch Processing Centre (keeping Scan Restoration Studio intact) displaying filename, type, page/image count, mode, current operation, progress, speed, succeeded/failed pages, ETA, output folder, and status; wired to Add Files, Add Folder, Drag-and-Drop, Start All, Pause, Resume, Cancel, Retry Failed, Remove Queued, Open Output Folder, and Export Results | `v1.2-2.3.1`, `v1.2-3.1.1` | UI, QA | 4 | 18m / 24m / 32m | 26k / 34k | All 10 Batch Processing Centre controls wired to live FFI batch queue; independent failed-item retry, pause/resume/cancel, and responsive desktop/mobile layouts verified in widget tests (`0` overflow). |
| `v1.2-3.3.1` | `v1.2-3` / `v1.2-3.3` | **Enhanced PDF/Image Viewer OCR Controls (`app/lib/features/viewer/`):** add **OCR Selected Pages** dialog, **Generate Searchable PDF** for images, non-Library PDFs & selected pages, **View Extracted Text** full drawer/copy/export (`TXT`/`MD`/`JSON`), per-run language/DPI/preprocess selectors, and original-vs-OCR comparison view | `v1.2-2.2.1`, `v1.2-3.1.1` | UI, PDF, QA | 3 | 14m / 20m / 26m | 22k / 28k | Viewer supports OCR Current Page, Selected Pages, Entire Document (Library & non-Library), Searchable PDF for PDFs & images, View/Copy/Export Extracted Text, and passes `flutter analyze` + widget/WCAG tests. |
| `v1.2-4.1.1` | `v1.2-4` / `v1.2-4.1` | **End-to-End Acceptance Suite, Corpus CER/WER, Large-PDF Benchmarks & `v1.2.0` Sign-Off:** execute all 15 acceptance tests (scanned page, multi-page PDF, selected pages, single PNG, multi JPG, mixed batch, large 300+ page PDF, PDFium reopen/search/copy/coords/order/immutability, offline verification, CPU vs accelerator benchmarks + CER/WER in `PERFORMANCE.md`), independent review, `1.2.0` manifest/SBOM alignment & sign-off | `v1.2-3.2.1`, `v1.2-3.3.1` | Rev, Perf, DevOps | 4 | 18m / 24m / 32m | 26k / 34k | All 15 acceptance tests pass offline with verified semantic text/coords/CER/WER; zero BLOCKER/HIGH review findings; `1.2.0` manifests/SBOMs/matrix/links/tests 100% green. |

### `v1.2` Rollup Summary (`Stages v1.2-0` → `v1.2-4`)

| Metric | Total (`11` Subphases) |
|---|---|
| **Expected Active Engineering Time** | `~249 min (~4.15 h)` |
| **Conservative Maximum Time** | `~336 min (~5.6 h)` |
| **Expected Total Tokens (Est.)** | `~276k (est.)` |
| **Maximum Hard-Cap Tokens (Est.)** | `~360k (est.)` |


---

## 17. `v2.1` Near-Original Fidelity & Coordinate-Exact Reconstruction Plan (`Stages 10` → `14`)

Derived on top of `v2.0.3` (`b8eba37`) to deliver `<2px` coordinate-exact unified space, Dual-Stream Stream A / Stream B preprocessing with zero-clip auto-crop, IoU DBNet NMS + LCS wide-line stitching, atomic `TextLine` `DocumentIr` preservation, hybrid neural/structural layout + lossless Stream A visual assets, page-scale typography & width-aware `Tz`/`Tc` PDF synthesis, 3-mode Viewer (`Original Scan` | `Enhanced Scan` | `Clean Digital`) with projective diagnostic overlays, and automated 8-genre Fidelity QA gates + regression-proof CI/CD. Full per-subphase status, verification outputs, and token actuals are tracked in [SUBPHASE_TRACKER.md](SUBPHASE_TRACKER.md).

| ID | Stage & Phase | Subphase Objective | Deps | Agents | Status |
|---|---|---|---|---|---|
| `10.1.1` | `10` / `10.1` | Full pipeline diagnostics (`PageGeometryTransform`, `OcrPipelineDiagnostics`) & unified post-deskew pre-crop `[0..1]` coordinate space (`<2px` error, eliminate `~18%` right-shift) | `v2.0.3` | `rust-ocr-image-engineer` + `principal-architect` | `VERIFIED` |
| `10.2.1` | `10` / `10.2` | Dual-stream preprocessing (**Stream A** visual/layout vs. **Stream B** OCR text) & zero-clip border-ink auto-crop guards | `10.1.1` | `scan-enhancement` + `rust-ocr-image-engineer` | `VERIFIED` |
| `11.1.1` | `11` / `11.1` | IoU-based DBNet NMS, overlap-based wide-line LCS stitching, and math/bullet/indent preservation | `10.2.1` | `ocr-research` + `rust-ocr-image-engineer` | `VERIFIED` |
| `11.2.1` | `11` / `11.2` | Atomic `TextLine` preservation through `DocumentIr` (`ir.rs`, `ir_builder.rs`, `text_blocks.rs`) & deterministic reading order | `11.1.1` | `document-reconstruction` + `ocr-research` | `VERIFIED` |
| `12.1.1` | `12` / `12.1` | Hybrid neural/heuristic layout engine (`PP-DocLayout`/`DocLayout-YOLO` ONNX) & lossless Stream-A visual asset extraction | `11.2.1` | `document-reconstruction` + `ocr-research` | `VERIFIED` |
| `12.2.1` | `12` / `12.2` | Multi-level list nesting (`0..=3`), inline emphasis, indentation & multi-format structural parity (`PDF`/`DOCX`/`HTML5`/`XLSX`/`CSV`) | `12.1.1` | `document-reconstruction` | `VERIFIED` |
| `13.1.1` | `13` / `13.1` | Original typography & margin recovery + width-aware `Tz`/`Tc` coordinate-exact `#FFFFFF` PDF reconstruction | `12.2.1` | `document-reconstruction` | `VERIFIED` |
| `13.2.1` | `13` / `13.2` | 3-Mode Viewer (`Original Scan` \| `Enhanced Scan` \| `Clean Digital`) & projective `<2px` diagnostic overlays | `13.1.1` | `flutter-config-ui-engineer` + `rust-ocr-image-engineer` | `VERIFIED` |
| `14.1.1` | `14` / `14.1` | Automated Fidelity QA gates (`line`/`word`/`char`/`IoU`/`<2px`/margin/overflow/`CER`/`SSIM`/`LPIPS-proxy`) & 8-genre `--release` corpus benchmarks | `13.2.1` | `qa-perf-verifier` + `quality-assurance` | `VERIFIED` |
| `14.2.1` | `14` / `14.2` | Regression-proof CI/CD quality gates (`.github/workflows/ci.yml` + `run_qa_perf_gate.py`), offline scalability audit & `v2.1.0` release sign-off | `14.1.1` | `production-readiness` + `principal-architect` | `VERIFIED` |



---

## 18. `v2.2` Exact Figure Parity, Uniform Typography & MRC Pipeline Plan (`Stages 15` → `18`)

Derived from live Page 2 `Clean Digital` and `Original Scan` visual inspection atop `v2.1.0` (`dbff8dc`). Full budgets, dependencies, target files, and acceptance gates are tracked in [SUBPHASE_TRACKER.md](SUBPHASE_TRACKER.md).

- **Stage 15 (`15.1.1`..`15.2.2` — `370k tokens | 66 min`):** Audit and eliminate Y-flip/crop-offset figure corruption (`y0 < 0.45`, `IoU >= 0.85`), restore cropped diagrams with non-destructive `#FFFFFF` whitening & color preservation, and deduplicate internal figure OCR labels from `Paragraph` blocks while preserving captions.
- **Stage 16 (`16.1.1`..`16.2.2` — `390k tokens | 71 min`):** Quantize page-wide body/list font size (`0.0 pt` std-dev, `0.72 * median_line_pt`), enforce heading/caption/footer tiers + `Tz` width fitting (`90%–100%`), recover span-level bold weights (`> 1.25x` page median ink density), and emit explicit `• ` bullets with hanging indents + bottom-anchored footer (`y1 <= 0.98`).
- **Stage 17 (`17.1.1`..`17.2.2` — `525k tokens | 93 min`):** Add adaptive DBNet line-crop padding (`8%–12%`), tighten `ctc.rs` space thresholds (`CER < 0.015`, math-safe), upgrade `docintel-image` to MRC foreground/background separation (`<= 250 ms` A4 150 DPI, `#FFFFFF >= 98%`), and embed 1:1 coordinate-exact `SearchablePdfWriter` text layers (`SSIM >= 0.98`) in `Enhanced Scan`.
- **Stage 18 (`18.1.1`..`18.2.2` — `310k tokens | 60 min`):** Lock in hard `diff_validator.rs` fidelity assertions (`IoU >= 0.80`, body font std-dev `== 0.0 pt`, bottom overflow `== 0`, `CER < 0.015`), re-verify 351-page book acceptance & Tier A `<= 450 MB` RSS, sync Flutter Viewer counts/modes, and complete full QA & release sign-off.

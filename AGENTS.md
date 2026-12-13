---
description: Global Engineering Contract for the Local-First Cross-Platform Document Intelligence Platform.
---

# Global Engineering Contract (`AGENTS.md`)

All AI agents, subagents, and human contributors MUST obey this contract across every stage, phase, and subphase.

## 1. Mission & Non-Negotiable Architecture

- **Product:** Privacy-first, offline-capable, cross-platform Document Intelligence Platform targeting **Android, iOS/iPadOS, Windows, Linux, and macOS**.
- **Stack (`ADR-001`..`ADR-008`):**
  - UI: Flutter / Dart (`flutter_riverpod`, `go_router`, Material 3 adaptive).
  - Core: Modular Rust workspace (`crates/docintel-*`) exposed solely via `docintel-ffi` (`flutter_rust_bridge` v2).
  - PDF: Hybrid PDFium (`pdfium-render`) + pure-Rust `lopdf` / `pdf-writer`. **NEVER** add AGPL/GPL engines (MuPDF, Poppler).
  - Image: Pure-Rust primary (`image`, `imageproc`, `fast_image_resize`, `ndarray`, `rayon`); OpenCV (`Apache-2.0`, `OPENCV_ENABLE_NONFREE=OFF`) is strictly optional and benchmark-gated.
  - OCR & AI: ONNX Runtime (`ort`) with PaddleOCR ONNX models (+ optional Tesseract fallback) and dynamic hardware EPs (CoreML, XNNPACK, DirectML) + mandatory CPU fallback.
  - Storage: Bundled SQLite (`rusqlite` + FTS5) + content-addressed local blob store + optional SQLCipher encryption.
  - Python is **development, benchmarking, and model-prep ONLY** — never a production runtime dependency.

## 2. Privacy & Zero-Egress Security Contract

1. **Zero Document-Data Egress:** Document contents, page images, OCR text, thumbnails, filenames, and document-derived telemetry MUST NEVER be transmitted over the network.
2. **Compile-Time Network Isolation:** Every processing, orchestration, storage, and FFI crate (`docintel-types`, `docintel-storage`, `docintel-pdf`, `docintel-image`, `docintel-ai`, `docintel-ocr`, `docintel-reconstruct`, `docintel-core`, `docintel-ffi`) MUST have **zero HTTP/socket/network dependencies** (enforced via `cargo-deny`).
3. **Isolated Updater:** Only `docintel-models` may perform optional, user-initiated HTTPS downloads for signed model manifests, weights, language packs, and app updates. It must never receive document objects.
4. **Supply-Chain Integrity:** Verify **Ed25519 signature + SHA-256 checksum** before installing any model or update; stage atomically with rollback on failure.
5. **Untrusted Input Hardening:** Enforce `ResourceLimits` (max image dimensions/pixels, archive byte/ratio bomb limits, PDF nesting/size caps, canonicalized paths) before decoding untrusted inputs. Isolate C/C++ FFI behind minimal audited `unsafe` blocks with `catch_unwind` at every FFI boundary.
6. **Local Hygiene:** Store working files in OS app-private directories, clean up temp files via RAII, and redact document text/paths from structured logs and error messages.

## 3. Implementation & Quality Discipline

- **Real Implementations Only:** No mock, dummy, placeholder, simulated, or hardcoded production logic. No fake success responses. No silently ignored errors. No inert UI controls.
- **Licensing:** Follow Tier 1–3 policy (`docs/audit/0.1.3-dependency-licensing-security-audit.md`). Reject `GPL`, `AGPL`, `SSPL`, `CC-BY-NC`, and unlicensed crates/models. Pin lockfiles and native artifacts by SHA-256.
- **Testing & Coverage:** Target **>= 95% meaningful test coverage** on critical processing and business logic. Validate semantic outputs (page count, ordering, text accuracy, schema-valid exports), not merely exit codes. Never claim completion without executed command/test evidence.
- **Performance:** Minimize allocations/copies, use bounded concurrency and memory-aware streaming (especially for mobile Tier A <= 450 MB RSS), provide deterministic CPU fallbacks, and benchmark before/after optimizations.
- **Append-Only History:** `TODO.md` and `CHANGELOG.md` are **append-only**. Never overwrite or delete historical entries; record corrections as dated additions. Never delete working functionality without explicit approval.

## 4. Strict Subphase Approval Gate (Mandatory)

1. Work on **exactly ONE subphase at a time** (see `ROADMAP.md` and `PROJECT_STATUS.md`).
2. Before starting a subphase, declare: objective, assigned agents, expected/max time, expected/max token budget, and acceptance criteria.
3. Complete implementation, tests, independent review, and documentation updates for that subphase.
4. Update `PROJECT_STATUS.md` (`VERIFIED` until user approves → `APPROVED`).
5. Deliver the 15-point Subphase Completion Report with verifiable evidence, then **STOP** and wait for explicit user approval before starting the next subphase.
6. Never automatically continue into the next subphase, even if it appears obvious or trivial.

## 5. Budget Control & AI Deviation Course Correction

- **Budget Thresholds:** At **70%** reassess progress/risks; at **85%** drop optional work and prioritize acceptance criteria; at **100%** hard-stop new scope and report blocker + recovery plan. Never fabricate hidden token counts; label proxy estimates clearly as `(est.)`.
- **Deviation Detection:** Immediately interrupt and re-anchor upon detecting scope creep, unrequested features, redundant analysis, unauthorized architecture changes, mock/fake tests, ignored failures, license violations, or regressions.
- **Context Efficiency:** Reuse `AGENTS.md`, `.agents/rules/`, `.agents/skills/`, and project docs on demand rather than reloading redundant instructions.

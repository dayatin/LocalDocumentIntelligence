---
description: Global Engineering Contract for the Local-First Cross-Platform Document Intelligence Platform.
---

# Global Engineering Contract (`AGENTS.md`)

All agents and contributors MUST obey these non-negotiable invariants across every stage and subphase.

## 1. Architecture & Zero-Egress Security

- **Offline-First 5-OS Stack (`ADR-001`..`ADR-011`):** Flutter/Dart (`flutter_riverpod`, `go_router`, Material 3) over a single `docintel-ffi` (`flutter_rust_bridge` v2) bridge into 11 modular `crates/docintel-*` Rust crates.
- **PDF & Image Engines:** Hybrid PDFium (`pdfium-render`) + pure-Rust `lopdf`/`pdf-writer` (never `GPL`/`AGPL` engines like MuPDF or Poppler). Pure-Rust image restoration (`docintel-image`) with color-photo preservation.
- **OCR, AI & Reconstruction:** Local ONNX Runtime (`ort`) + PaddleOCR ONNX (+ optional Tesseract fallback) and hardware EPs (CoreML, XNNPACK, DirectML) with CPU fallback; provenance-aware `DocumentIr` reconstruction emitting digital `#FFFFFF` PDFs/DOCX/MD/XLSX/CSV. Python is **dev/scripts ONLY**.
- **Zero Document-Data Egress:** Document bytes, images, OCR text, filenames, and telemetry MUST NEVER leave the device. All 10 non-updater crates have **zero HTTP/socket/TLS crates** (`cargo deny --offline` enforced).
- **Isolated Updater:** Only `docintel-models` may perform opt-in HTTPS model downloads gated by `Offline Lock` and verified via **Ed25519 + SHA-256**; it never receives document objects.
- **Rust Safety & FFI:** `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]` workspace-wide; wrap every C/C++ and `docintel-ffi` boundary in `std::panic::catch_unwind`. Validate untrusted inputs against `ResourceLimits`, check `CancelToken`, use RAII temp dirs, and redact logs/errors.

## 2. Quality & No-Mock Discipline

- **Real Implementations Only:** Zero stubs (`todo!()`, `unimplemented!()`, fake returns, inert UI `onPressed: () {}`). Preserve working features; keep `TODO.md` and `CHANGELOG.md` **append-only**.
- **No Mock-Only Sign-Off:** OCR and reconstruction subphases MUST verify against **real scanned PDF/image fixtures** (non-empty accurate text, clean-white metrics, isolated figures, valid PDF/DOCX), never exit codes or mocks alone.

## 3. Strict Single-Subphase Gate & Budgets

1. Execute **EXACTLY ONE** subphase per turn via **Explore → Plan → Execute → Verify**.
2. Check budget thresholds: **70%** reassess, **85%** drop optional work, **100%** hard-stop and escalate (`(est.)` proxy counts). Trigger `@course-correction-audit` (`drift-corrector`) on >70% budget, scope drift, stubs, or >2 consecutive failures.
3. Update `SUBPHASE_TRACKER.md` (status, verify output, actuals vs. budget) and `PROJECT_STATUS.md` before finishing.
4. Deliver the Subphase Completion Report, **HARD STOP**, and wait for explicit **`PROCEED TO <ID>`** before starting the next subphase.

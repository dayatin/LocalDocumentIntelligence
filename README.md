# Local-First Cross-Platform Document Intelligence Platform

A privacy-first, 100% offline-capable, high-performance modular Document Intelligence Platform targeting **Android, iOS/iPadOS, Windows, Linux, and macOS**.

## Core Capabilities

- **PDF Engine:** High-fidelity PDFium rendering + memory-safe pure-Rust page manipulation (`lopdf`/`pdf-writer`), metadata, annotations, text/image extraction, and multi-format export.
- **Image Restoration:** Pure-Rust document scan restoration (auto-crop, perspective homography, deskew, denoise, shadow/illumination correction, contrast/Sauvola binarization, sharpening) without hallucinating content.
- **Local OCR & Layout Intelligence:** Native Rust PaddleOCR ONNX execution via ONNX Runtime (+ optional Tesseract fallback) for multilingual text, reading order, tables, math formulas, handwriting uncertainty flags, and searchable PDFs.
- **Document Reconstruction:** Provenance-aware Document IR (`Recovered` vs. `Inferred` + confidence) emitting schema-valid DOCX (OOXML) and PDF with original-vs-reconstructed diff validation.
- **Local AI & Model Management:** Dynamic hardware execution providers (CoreML, XNNPACK, DirectML + deterministic CPU fallback), adaptive `tiny`/`standard`/`accurate` tiers, offline model import, and Ed25519 + SHA-256 verified downloads.
- **Zero Document-Data Egress:** All document processing, OCR, AI inference, and storage execute locally; processing crates have zero network dependencies enforced at compile/CI time.

## Architecture Overview

- **UI:** Flutter / Dart (`flutter_riverpod`, `go_router`, Material 3 adaptive) in `app/`
- **Core:** Modular Rust workspace (`crates/docintel-*`) exposed solely via `docintel-ffi` (`flutter_rust_bridge` v2)
- **Storage:** Bundled SQLite (`rusqlite` + FTS5) + app-private content-addressed blob store + AES-256-GCM `SealedDatabaseSession` (`ADR-010`) + optional SQLCipher hooks

See [ARCHITECTURE.md](ARCHITECTURE.md), [PROJECT_TREE.md](PROJECT_TREE.md), and [DECISIONS.md](DECISIONS.md) for full details.

## Quick Links

- [PROJECT_STATUS.md](PROJECT_STATUS.md) — Current stage, phase, and subphase progress
- [ROADMAP.md](ROADMAP.md) — Complete 95-subphase Stage 0–10 roadmap & budgets
- [REQUIREMENTS.md](REQUIREMENTS.md) — All 87 traceable `REQ-*` requirements
- [DEVELOPMENT.md](DEVELOPMENT.md) — Local environment setup & build commands
- [SECURITY.md](SECURITY.md) & [PRIVACY.md](PRIVACY.md) — Threat model & zero-egress guarantees
- [TESTING.md](TESTING.md) & [PERFORMANCE.md](PERFORMANCE.md) — Quality gates & resource budgets
- [RELEASE.md](RELEASE.md), [SBOM.md](SBOM.md) & [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) — Standalone releases, SBOMs & licenses
- [LICENSE.md](LICENSE.md) — Apache License 2.0

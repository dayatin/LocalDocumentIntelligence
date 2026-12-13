# Architecture Decision Records (`DECISIONS.md`)

All significant architectural, stack, licensing, and trade-off decisions are recorded chronologically below.

| ADR ID | Date | Status | Decision | Key Rationale & Trade-Offs |
|---|---|---|---|---|
| `ADR-001` | 2026-12-13 | Accepted | **Flutter + `flutter_riverpod` + `go_router` + Material 3** for UI | Single cross-platform codebase for all 5 OSes; compile-safe DI/testing with Riverpod; declarative desktop/mobile navigation. |
| `ADR-002` | 2026-12-13 | Accepted | **`flutter_rust_bridge` v2** as sole Dart ↔ Rust FFI layer | Eliminates manual `dart:ffi` unsafe boilerplate; supports Rust `async`, `StreamSink` progress, zero-copy `Uint8List`/`Vec<u8>`, and panic guards across all 5 OSes. |
| `ADR-003` | 2026-12-13 | Accepted | **Hybrid PDFium (`pdfium-render`) + Pure Rust (`lopdf`/`pdf-writer`)** | Chrome-grade PDF rendering accuracy + memory-safe Rust structural edits under `Apache-2.0`/`BSD-3`/`MIT`. Rejects MuPDF (`AGPL-3.0`) and Poppler (`GPL`) due to copyleft restrictions. |
| `ADR-004` | 2026-12-13 | Accepted | **Pure-Rust primary image pipeline + optional benchmark-gated OpenCV** | Avoids 25–60 MB per-ABI C++ binary bloat and NDK/Xcode ABI fragility; OpenCV (`Apache-2.0`, `OPENCV_ENABLE_NONFREE=OFF`) permitted only via Cargo feature if Stage 3 benchmarks prove pure-Rust cannot meet latency/accuracy targets. |
| `ADR-005` | 2026-12-13 | Accepted | **Native Rust PaddleOCR (PP-OCRv4/v5 ONNX) + optional Tesseract fallback** | State-of-the-art scan/multilingual OCR via ONNX Runtime with zero Python production runtime; Tesseract covers long-tail rare scripts behind unified `OcrEngine` trait. |
| `ADR-006` | 2026-12-13 | Accepted | **ONNX Runtime (`ort`) with dynamic hardware EPs + CPU fallback** | Unified inference engine for OCR, layout, tables, math, and local AI; routes CoreML (Apple), XNNPACK (Android — avoiding deprecated Android 15 NNAPI), DirectML (Windows), with automatic deterministic CPU fallback. |
| `ADR-007` | 2026-12-13 | Accepted | **Bundled SQLite (`rusqlite` + FTS5) + local blob store + optional SQLCipher** | Embedded ACID storage and fast offline full-text search; optional AES-256 DB encryption via SQLCipher (`BSD-3-Clause`) with OS keychain key storage and documented Apple export compliance. |
| `ADR-008` | 2026-12-13 | Accepted | **Canonical provenance-aware Document IR → pure-Rust DOCX (`zip`+`quick-xml`) & PDF (`pdf-writer`)** | Preserves explicit `Recovered` vs. `Inferred` provenance + confidence; zero external Office/LibreOffice runtime; bundles `OFL-1.1` fallback fonts. |
| `ADR-009` | 2026-12-13 | Accepted | **Apache License 2.0 (`Apache-2.0`)** as project license | Provides explicit patent grant, aligns with PDFium/OpenCV/PaddleOCR/Tesseract, and supports open-source & commercial distribution across all 5 OS stores. |

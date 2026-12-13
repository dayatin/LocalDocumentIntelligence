# System Architecture (`ARCHITECTURE.md`)

**Canonical Source:** Promoted from [docs/architecture/0.2.3-architecture-and-interfaces.md](docs/architecture/0.2.3-architecture-and-interfaces.md), [0.2.1-platform-feasibility-assessment.md](docs/architecture/0.2.1-platform-feasibility-assessment.md), [0.2.2-technology-selection.md](docs/architecture/0.2.2-technology-selection.md), and [0.2.4-performance-resource-budgets.md](docs/architecture/0.2.4-performance-resource-budgets.md).

---

## 1. Layered System Design & Zero-Egress Boundary

```mermaid
flowchart TD
    UI["Flutter / Dart UI (app/lib/ — Riverpod + go_router + Material 3)"]
    FFI["docintel-ffi (flutter_rust_bridge v2 — Panic Guard + Zero-Copy + StreamSink)"]
    CORE["docintel-core (Bounded Scheduler, Checkpointing, Redacted Logs)"]
    STORE["docintel-storage (SQLite + FTS5 + Optional SQLCipher + Blob Store)"]
    ENG["Offline Engines — ZERO NETWORK DEPS (pdf, image, ai, ocr, reconstruct, types)"]
    MOD["docintel-models (Isolated Opt-in HTTPS + Offline Import + Ed25519/SHA-256)"]

    UI --> FFI
    FFI --> CORE
    FFI --> MOD
    CORE --> STORE
    CORE --> ENG
    STORE --> ENG
```

### Architectural Invariants
1. **Compile-Time Network Isolation:** Every processing, orchestration, storage, and FFI crate (`docintel-types`, `docintel-storage`, `docintel-pdf`, `docintel-image`, `docintel-ai`, `docintel-ocr`, `docintel-reconstruct`, `docintel-core`, `docintel-ffi`) has **zero HTTP/socket/network dependencies** (`cargo-deny` enforced).
2. **Isolated Updater:** `docintel-models` is the sole crate permitted optional user-initiated HTTPS access for signed models/language packs/updates, and it never receives document objects or text.
3. **Panic-Safe FFI:** All C/C++ bindings (PDFium, ONNX Runtime, optional OpenCV) and `docintel-ffi` entry points catch panics via `std::panic::catch_unwind`.
4. **Streaming & Bounded Memory:** Multi-page documents stream page-by-page through bounded channels with cooperative `CancelToken` checks and SQLite per-page `job_checkpoints` for crash-safe mobile resume.
5. **Provenance-Aware IR:** `docintel-types::DocumentIr` tags every reconstructed span/block with `Confidence(f32)` and `Provenance` (`RecoveredDirect`, `RecoveredOcr`, `InferredLayout`, `InferredTypography`).

## 2. Rust Workspace Crates (`crates/`)

- `docintel-types` — Domain types, `DocumentIr`, `ResourceLimits`, `DocIntelError`, `CancelToken`.
- `docintel-storage` — SQLite + FTS5 + optional SQLCipher + content-addressed blob store + RAII temp manager.
- `docintel-pdf` — Hybrid PDFium (`pdfium-render`) + pure-Rust (`lopdf`/`pdf-writer`).
- `docintel-image` — Pure-Rust image restoration pipeline (+ optional benchmark-gated OpenCV `NONFREE=OFF`).
- `docintel-ai` — ONNX Runtime (`ort`) wrapper, hardware probe, CoreML/XNNPACK/DirectML + CPU fallback.
- `docintel-ocr` — PaddleOCR ONNX pipeline + optional Tesseract fallback, layout, tables, math, searchable PDFs.
- `docintel-reconstruct` — IR builder, pure-Rust DOCX (OOXML) & PDF emitters, original-vs-reconstructed diff validator.
- `docintel-models` — Versioned local model registry, offline import, opt-in HTTPS download, Ed25519 + SHA-256 verification.
- `docintel-core` — Bounded job scheduler, multi-stage pipelines, checkpointing, redacted `tracing` logging.
- `docintel-ffi` — `flutter_rust_bridge` v2 public API surface and `StreamSink<JobEvent>` bridge.
- `docintel-bench` — Dev-only `criterion` performance benchmark suite.

For detailed Rust trait signatures, SQLite schema, and Flutter feature modules, see [docs/architecture/0.2.3-architecture-and-interfaces.md](docs/architecture/0.2.3-architecture-and-interfaces.md).

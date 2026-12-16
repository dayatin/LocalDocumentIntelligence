# Comprehensive Project Walkthrough — Local-First Cross-Platform Document Intelligence Platform (`DocIntel`)

**Version / Release:** `v2.1.0` (`main`; prior tags `v1.0.0`..`v2.0.3`)  
**License:** [Apache License 2.0](../LICENSE.md)  
**Target Platforms:** Android (`arm64-v8a`, `x86_64`), iOS/iPadOS (`arm64`), Windows (`x86_64`), Linux (`x86_64`), macOS (`arm64`/universal)

---

## 1. What DocIntel Is & Core Invariants

DocIntel is a **privacy-first, offline-capable, cross-platform Document Intelligence Platform** built with **Flutter/Dart** over a modular **Rust** workspace bridged through **`flutter_rust_bridge` v2 (`2.12.0`)**:

1. **Hybrid PDF Viewing, Editing & Permanent Redaction:** PDFium (`pdfium-render 0.9.7`) rendering with bounded LRU viewport tile caching, pure-Rust `lopdf 0.48` / `pdf-writer 0.15` page ops, Unicode `/Info` + XMP metadata authoring/stripping, `/AP` annotations, and irreversible black-box PII redaction.
2. **Pure-Rust Scan & Image Restoration (`docintel-image`):** Header-guarded multi-format decode (`PNG`, `JPEG`, `WebP`, `BMP`, multi-page `TIFF`), coarse 0°/90°/180°/270° rotation, projection-profile fine deskew, page-border convex-hull crop + keystone homography, van Herk shadow removal, `#FFFFFF` background synthesis + Sauvola binarization with color-photo protection masking, and Lanczos-3 scaling.
3. **Universal Local OCR & Clean Digital / Searchable PDF Synthesis (`docintel-ocr`, `docintel-core`):** Local ONNX Runtime (`ort 2.0.0-rc.15`) PaddleOCR (`DBNet` + `cls` 180° angle classifier + `SVTR/CTC` width-bucketed decoder) and optional local Tesseract fallback, multi-modal `PdfOcrService` / `ImageOcrService` / `BatchOcrOrchestrator`, clean `#FFFFFF` digital PDF reconstruction by default, and optional `"Preserve Original Scan"` invisible overlay mode (`SearchablePdfWriter`).
4. **Provenance-Aware Semantic Document Reconstruction & Visual Diffing (`docintel-reconstruct`):** Deduplicated `DocumentIr` with per-block `Confidence(f32)` + `Provenance`, text-masked diagram/figure isolation (no full-page `#1 Figure` leaks), XY-cut multi-column reading order, merged-cell tables, real bundled `OFL-1.1` / `Apache-2.0` TrueType font embedding (`Roboto`, `PT Serif`, `IBM Plex Mono`), ECMA-376 `.docx`, digital `#FFFFFF` `.pdf` (`pdf_emitter.rs`), self-contained offline HTML5 (`html_emitter.rs`), Markdown, `.xlsx`/`.csv`/`.tsv`, and SSIM/PSNR/CER visual diff validation.
5. **Local Document Intelligence (`docintel-ai`):** Offline category classification, extractive summarization with page citations, key-value extraction, and offline glossary/ONNX translation — plus hardware probing (`DirectML`, `CoreML`, `XNNPACK`, `CPU`) and a 1-second EP micro-benchmark.
6. **Persistent Mixed-Batch Queue & Verified Offline Model Hub (`docintel-storage`, `docintel-models`):** SQLite (`rusqlite 0.44`) + FTS5 full-text search, SHA-256 content-addressed blob vault, AES-256-GCM sealing + optional SQLCipher hook, persistent `batch_ocr_tasks` crash recovery, offline bundle/`.onnx` import, and opt-in HTTPS starter-pack downloads verified via SHA-256 / Ed25519.

### Non-Negotiable Engineering Invariants
- **Zero Document-Data Egress ([ARCHITECTURE.md](../ARCHITECTURE.md), [PRIVACY.md](../PRIVACY.md)):** Document bytes, page images, OCR text, thumbnails, filenames, and telemetry never leave the device.
- **Compile-Time Network Isolation ([deny.toml](../deny.toml)):** All `10` core/engine/bridge crates (`docintel-types`, `docintel-storage`, `docintel-pdf`, `docintel-image`, `docintel-ai`, `docintel-ocr`, `docintel-reconstruct`, `docintel-core`, `docintel-ffi`, `docintel-bench`) contain **zero HTTP/socket/TLS crates**. Only `docintel-models` may use `ureq 3.6` (`native-tls-no-default`, native platform verifier), gated by `Offline Lock` and never receiving document objects.
- **Panic-Safe FFI & Workspace Safety ([Cargo.toml](../Cargo.toml), [guard.rs](../crates/docintel-ffi/src/guard.rs)):** `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]` enforced workspace-wide, with `std::panic::catch_unwind` at `docintel-ffi` and C++ boundaries plus path/PII log redaction.
- **Permissive License Discipline (`ADR-003`, `ADR-009`):** `Apache-2.0` project license; copyleft PDF engines (`MuPDF`, `Poppler`) are explicitly banned via `cargo-deny`.
- **Zero Production Python:** Python exists solely for build, SBOM, matrix, and QA automation scripts in [scripts/](../scripts/).

---

## 2. Layered Architecture & Architecture Decision Records

```text
┌───────────────────────────────────────────────────────────────────────────┐
│ Flutter / Dart UI (app/lib — flutter_riverpod + go_router + Material 3)   │
│  ├─ Library (cover cards, FTS5 search, multi-select batch ops, merge)     │
│  ├─ Viewer (progressive tiles, redact, Clean #FFFFFF Digital View, diff)  │
│  ├─ OCR & Convert (Single/Selected/Full PDF, Single/Multi Image, Folder)  │
│  ├─ Batch Queue (Batch OCR Centre + Scan Restoration Studio)              │
│  ├─ Models (hardware capability report, Apache-2.0 starter packs, Ed25519)│
│  └─ Settings (themes/palettes/sepia, ProcessingProfile presets, 1s EP)    │
└────────────────────────────────────┬──────────────────────────────────────┘
                                     │ 88 FRB v2 endpoints + StreamSink
                                     ▼
┌───────────────────────────────────────────────────────────────────────────┐
│ docintel-ffi (crates/docintel-ffi — api.rs, guard.rs, *_bridge.rs)        │
└───────────────┬────────────────────────────────────────────┬──────────────┘
                │                                            │
                ▼                                            ▼
┌────────────────────────────────────────┐   ┌──────────────────────────────┐
│ docintel-core                          │   │ docintel-models              │
│ (pdf_ocr, image_ocr, batch_ocr,        │   │ (curated Apache-2.0 packs,   │
│  profile, output_validator, scheduler, │   │  registry, Ed25519 signing,  │
│  power, logging, intelligence_pipeline)│   │  isolated opt-in downloader) │
└───────┬────────────────────────┬───────┘   └──────────────────────────────┘
        │                        │
        ▼                        ▼
┌───────────────────┐  ┌────────────────────────────────────────────────────┐
│ docintel-storage  │  │ Offline Rust Engines (ZERO network dependencies)   │
│ (SQLite v4 + FTS5,│  │  ├─ docintel-types  (DocumentIr, ProcessingProfile)│
│  BlobStore SHA256,│  │  ├─ docintel-pdf    (PDFium + lopdf/pdf-writer)    │
│  AES-256-GCM /    │  │  ├─ docintel-image  (pure-Rust restoration stages) │
│  SQLCipher hook,  │  │  ├─ docintel-ai     (ORT + EP + AI intelligence)   │
│  RAII temp dirs)  │  │  ├─ docintel-ocr    (PaddleOCR/Tesseract + layout) │
└───────────────────┘  │  └─ docintel-reconstruct (DOCX/PDF/XLSX + diff)    │
                       └────────────────────────────────────────────────────┘
```

### Key ADRs ([DECISIONS.md](../DECISIONS.md))

| ADR | Decision | Summary Rationale |
|---|---|---|
| `ADR-001` | Flutter + Riverpod + `go_router` + Material 3 | Single adaptive UI across desktop & mobile with testable DI |
| `ADR-002` | `flutter_rust_bridge` v2 (`2.12.0`) | Zero-copy buffers, Rust async, `StreamSink` progress, panic isolation |
| `ADR-003` | Hybrid PDFium + `lopdf` / `pdf-writer` | High-fidelity rendering + safe Rust mutations without GPL/AGPL (`MuPDF`/`Poppler`) |
| `ADR-004` | Pure-Rust primary image pipeline | Avoids OpenCV binary bloat while meeting per-stage latency budgets |
| `ADR-005` | Native Rust PaddleOCR ONNX + optional Tesseract | Zero Python runtime; unified `OcrEngine` trait |
| `ADR-006` | ONNX Runtime (`ort`) + CoreML/DirectML/XNNPACK + CPU | Hardware acceleration where available; NNAPI omitted (deprecated Android 15) |
| `ADR-007` | Bundled SQLite + FTS5 + local blob store | Fast ACID storage, `ocr_page_cache`, and full-text search offline |
| `ADR-008` | Provenance-aware `DocumentIr` → OOXML/PDF | Explicit `Recovered` vs `Inferred` provenance + `OFL-1.1` fallback fonts |
| `ADR-009` | `Apache-2.0` project license | Patent grant + mobile/desktop store compatibility |
| `ADR-010` | Pure-Rust AES-256-GCM `SealedDatabaseSession` primary | Avoids `WTFPL` / OpenSSL friction while retaining optional `sqlcipher` feature |
| `ADR-011` | Manifest/sandbox split vs. offline model provisioning | Sandboxed builds omit network client entitlements and import local bundles |

---

## 3. End-to-End Processing Pipelines (`ProcessingProfile` → Clean `#FFFFFF` Digital Output)

Unified configuration lives in [profile.rs](../crates/docintel-types/src/profile.rs), persisted via SQLite schema `v4` in [profile.rs](../crates/docintel-core/src/profile.rs) and synced across Flutter via [processing_profile_controller.dart](../app/lib/core/settings/processing_profile_controller.dart):

- **Built-in & Custom Presets:** `"Fast Scan"`, `"Clean Digital Book"`, `"Archival High-Accuracy"`, and `"Custom"` (accuracy tier `tiny`/`standard`/`accurate`, languages, layout options, 8+ restoration toggles, output mode, companion exports, DPI/compression, EP, batch concurrency).
- **Default Scanned Page / PDF Pipeline:**
  1. Render one PDF page at a time via `PdfiumEngine` (or decode raster/multi-page TIFF frame via `docintel-image`).
  2. Normalize geometry into a unified post-deskew, pre-crop `[0..1]` coordinate frame (`PageGeometryTransform`, `<2px` round-trip error) and fork **Dual-Stream Preprocessing (`DualStreamPreprocessResult`)**: **Stream A** (`stream_a_visual`, shadow-flattened neutral `#FFFFFF` paper preserving faint `1px` Venn diagrams, chart axes, signatures & photos intact) and **Stream B** (`stream_b_ocr`, Sauvola/adaptive binarization for crisp OCR text recognition, dropped immediately after OCR) with border-ink zero-clip auto-crop guards (`crop.rs`, `geometry.rs`, `ocr_preprocess.rs`).
  3. Run `PaddleOcrEngine` (IoU-based `DBNet` NMS + `180° cls` + overlap-stitched DP LCS wide-line `CTC` decoding) or local Tesseract fallback, preserving every recognized line as an atomic `TextLine` through `DocumentIr` (`ir.rs`) with anti-scramble total-order layout clustering (`layout.rs`, `table.rs`) and `ocr_page_cache` + FTS5 indexing.
  4. Construct `DocumentIr` (`ir_builder.rs`) fusing optional `PP-DocLayout`/`DocLayout-YOLO` ONNX neural regions with structural heuristics (`layout_model.rs`), masking recognized text before isolating lossless Stream-A figures/diagrams/charts/signatures (`media_tables.rs`, `0` full-page `#1 Figure` leaks), solving overlap-free page-scale typography & width-aware `Tz`/`Tc` line layout (`typography.rs`, `page_layout.rs`), and synthesizing a **clean `#FFFFFF` digital reconstructed PDF** ([pdf_emitter.rs](../crates/docintel-reconstruct/src/pdf_emitter.rs)) by default (or overlaying invisible `3 Tr` OCR text when `"Preserve Original Scan"` is selected).
  5. **3-Mode Viewer, Diagnostic Overlays & Multi-Core Acceleration (`v2.0.0`–`v2.1.0`):** `DocumentViewerScreen` provides `[Original Scan | Enhanced Scan | Clean Digital]` modes—where **Enhanced Scan** displays Stream A shadow-flattened `#FFFFFF` pages with `<2px`-aligned selectable `3 Tr` words—plus toggleable projective diagnostic overlays (`OCR lines`, `Layout`, `Figures`, `Tables`) and a floating `Coord transform HUD`. Single-flight cached OCR reuses results across modes without canvas blackout on zoom, while `PdfOcrService` / `ImageOcrService` / `ActiveSessionPool` parallelize pages across bounded workers (`3.90x` speedup on 24p A4 at `51.16 MB` peak RSS).

---

## 4. Rust Workspace Deep Dive ([crates/](../crates/))

All `11` workspace crates share dependencies and lints from the root [Cargo.toml](../Cargo.toml).

| Crate | Core Modules | Primary Responsibilities |
|---|---|---|
| **`docintel-types`** | [cancel.rs](../crates/docintel-types/src/cancel.rs), [error.rs](../crates/docintel-types/src/error.rs), [geometry.rs](../crates/docintel-types/src/geometry.rs), [ir.rs](../crates/docintel-types/src/ir.rs), [job.rs](../crates/docintel-types/src/job.rs), [limits.rs](../crates/docintel-types/src/limits.rs), [profile.rs](../crates/docintel-types/src/profile.rs) | Zero-dependency domain contracts: `DocumentIr` with `Confidence`/`Provenance`, `ResourceLimits` (Tier A/B/C pixel/page/nesting/archive caps), `ProcessingProfile`, `CancelToken`, `DocIntelError`. |
| **`docintel-storage`** | [blob_store.rs](../crates/docintel-storage/src/blob_store.rs), [db.rs](../crates/docintel-storage/src/db.rs), [encryption.rs](../crates/docintel-storage/src/encryption.rs), [migrations.rs](../crates/docintel-storage/src/migrations.rs), [temp.rs](../crates/docintel-storage/src/temp.rs) | Bundled SQLite v1–v4 migrations (`documents`, `tags`, `ocr_fts` FTS5, `ocr_page_cache`, `batch_ocr_tasks`, `processing_profiles`, `app_settings`), streaming 64 KiB SHA-256 `BlobStore`, AES-256-GCM sealing + optional SQLCipher hook, RAII `ScopedTempDir`. |
| **`docintel-pdf`** | [annotations.rs](../crates/docintel-pdf/src/annotations.rs), [corpus.rs](../crates/docintel-pdf/src/corpus.rs), [engine.rs](../crates/docintel-pdf/src/engine.rs), [export.rs](../crates/docintel-pdf/src/export.rs), [extract.rs](../crates/docintel-pdf/src/extract.rs), [limits_guard.rs](../crates/docintel-pdf/src/limits_guard.rs), [metadata.rs](../crates/docintel-pdf/src/metadata.rs), [page_ops.rs](../crates/docintel-pdf/src/page_ops.rs), [redaction.rs](../crates/docintel-pdf/src/redaction.rs), [searchable.rs](../crates/docintel-pdf/src/searchable.rs), [tile_cache.rs](../crates/docintel-pdf/src/tile_cache.rs), [tiled_renderer.rs](../crates/docintel-pdf/src/tiled_renderer.rs) | `PdfiumEngine` + `PooledDocPool`; bounded-byte `TileCache` (evicting far pages); 2-stage progressive `TiledPdfRenderer`; `O(V+E)` iterative structure/bomb guard supporting multi-hundred-bookmark `/Outlines` siblings (`v1.3.2`); `lopdf` page ops, XMP/Info metadata, `/AP` annotations, permanent text-stripping/raster-burning redaction, archival PDF/A-2b + raster/text exports, and `SearchablePdfWriter`. |
| **`docintel-image`** | [crop.rs](../crates/docintel-image/src/crop.rs), [decode.rs](../crates/docintel-image/src/decode.rs), [denoise.rs](../crates/docintel-image/src/denoise.rs), [enhance.rs](../crates/docintel-image/src/enhance.rs), [geometry.rs](../crates/docintel-image/src/geometry.rs), [illumination.rs](../crates/docintel-image/src/illumination.rs), [ocr_preprocess.rs](../crates/docintel-image/src/ocr_preprocess.rs), [pipeline.rs](../crates/docintel-image/src/pipeline.rs), [sharpen.rs](../crates/docintel-image/src/sharpen.rs), [types.rs](../crates/docintel-image/src/types.rs) | Header-validated EXIF-aware decoder (`PNG`/`JPEG`/`WebP`/`BMP`/multi-page `TIFF`), convex-hull auto-crop, 8×8 homography warp, cylindrical book-spine dewarp (`v2.0.0`), projection-profile deskew, bilateral + duplex bleed-through suppression, van Herk shadow removal, edge-variance-gated deblur, `#FFFFFF` Sauvola synthesis, Lanczos-3 scaling, and photo-safe `OcrPreprocessConfig`. |
| **`docintel-ai`** | [ep.rs](../crates/docintel-ai/src/ep.rs), [extensions.rs](../crates/docintel-ai/src/extensions.rs), [hardware.rs](../crates/docintel-ai/src/hardware.rs), [intelligence.rs](../crates/docintel-ai/src/intelligence.rs), [model_selector.rs](../crates/docintel-ai/src/model_selector.rs), [pruning.rs](../crates/docintel-ai/src/pruning.rs), [runtime.rs](../crates/docintel-ai/src/runtime.rs), [types.rs](../crates/docintel-ai/src/types.rs) | Dynamic `ort` discovery, bounded `ActiveSessionPool` (`prewarm_session_replicas`), live CPU/RAM/SIMD/accelerator probing, `DirectML`/`CoreML`/`XNNPACK` routing with warmup parity gate (`run_ep_micro_benchmark`), ORT `Level3` pruning, Tier A/B/C RSS model selector, offline document classification/summarization, and KV/translation extensions. |
| **`docintel-ocr`** | [ctc.rs](../crates/docintel-ocr/src/ctc.rs), [dbnet.rs](../crates/docintel-ocr/src/dbnet.rs), [engine.rs](../crates/docintel-ocr/src/engine.rs), [export.rs](../crates/docintel-ocr/src/export.rs), [handwriting.rs](../crates/docintel-ocr/src/handwriting.rs), [languages.rs](../crates/docintel-ocr/src/languages.rs), [layout.rs](../crates/docintel-ocr/src/layout.rs), [layout_model.rs](../crates/docintel-ocr/src/layout_model.rs), [math.rs](../crates/docintel-ocr/src/math.rs), [registry.rs](../crates/docintel-ocr/src/registry.rs), [table.rs](../crates/docintel-ocr/src/table.rs), [tesseract.rs](../crates/docintel-ocr/src/tesseract.rs), [types.rs](../crates/docintel-ocr/src/types.rs) | `PaddleOcrEngine` & `OcrEngineCache`, `OnnxLayoutDetector` (`layout_model.rs`), explicit space-aware `PP-OCRv4`/`v3` CTC decoder w/ `rec_max_width = 1440` + overlap slicing, `dbnet` unclip `1.65`, punctuation-space/dehyphenation normalization, XY-cut column & table sorting, math LaTeX parser, handwriting/uncertainty scoring, 29 language packs w/ RTL support, and optional local Tesseract discovery/TSV integration. |
| **`docintel-reconstruct`** | [diff_validator.rs](../crates/docintel-reconstruct/src/diff_validator.rs), [docx_emitter.rs](../crates/docintel-reconstruct/src/docx_emitter.rs), [html_emitter.rs](../crates/docintel-reconstruct/src/html_emitter.rs), [ir_builder.rs](../crates/docintel-reconstruct/src/ir_builder.rs), [media_tables.rs](../crates/docintel-reconstruct/src/media_tables.rs), [page_layout.rs](../crates/docintel-reconstruct/src/page_layout.rs), [pdf_emitter.rs](../crates/docintel-reconstruct/src/pdf_emitter.rs), [table_export.rs](../crates/docintel-reconstruct/src/table_export.rs), [text_blocks.rs](../crates/docintel-reconstruct/src/text_blocks.rs), [typography.rs](../crates/docintel-reconstruct/src/typography.rs) | Deduplicated `DocumentIrBuilder`, text-masked caption-corridor diagram/signature cropping, 2D merged-cell table normalization, real `OFL-1.1` / `Apache-2.0` SFNT font embedding (`Roboto`/`PT Serif`/`IBM Plex Mono`), multi-column collision-free layout solver, ECMA-376 `.docx`, `#FFFFFF` `.pdf`, self-contained offline HTML5 (`html_emitter.rs`), CSV/TSV/OOXML `.xlsx` tables, and SSIM/PSNR/CER visual diff validator. |
| **`docintel-models`** | [curated.rs](../crates/docintel-models/src/curated.rs), [downloader.rs](../crates/docintel-models/src/downloader.rs), [registry.rs](../crates/docintel-models/src/registry.rs), [signing.rs](../crates/docintel-models/src/signing.rs), [types.rs](../crates/docintel-models/src/types.rs) | Curated Apache-2.0 starter packs (`ppocr-v4-en-tiny`, `ppocr-v4-en-standard`, `ppocr-v4-multi-accurate`, `ppocr-v3-en-compact`) over verified HTTPS URLs with `RootCerts::PlatformVerifier`, resumable `.part` Range downloads gated by `Offline Lock`, local bundle/`.onnx` import, Ed25519 + SHA-256 verification, and atomic rollback. |
| **`docintel-core`** | [batch_ocr.rs](../crates/docintel-core/src/batch_ocr.rs), [image_ocr.rs](../crates/docintel-core/src/image_ocr.rs), [intelligence_pipeline.rs](../crates/docintel-core/src/intelligence_pipeline.rs), [logging.rs](../crates/docintel-core/src/logging.rs), [ocr_pipeline.rs](../crates/docintel-core/src/ocr_pipeline.rs), [output_validator.rs](../crates/docintel-core/src/output_validator.rs), [pdf_ocr.rs](../crates/docintel-core/src/pdf_ocr.rs), [power.rs](../crates/docintel-core/src/power.rs), [profile.rs](../crates/docintel-core/src/profile.rs), [scheduler.rs](../crates/docintel-core/src/scheduler.rs) | Parallel pooled `PdfOcrService` & `ImageOcrService`, persistent multi-worker `BatchOcrOrchestrator` w/ worker-local `ocr_page_cache` resume, `SingleFlightOcrCache`, `OutputValidator` (PDF/DOCX/HTML5/XLSX/TSV/CSV), `ProcessingProfile` SQLite/preset manager, `BoundedJobScheduler`, thermal/RSS governor, FTS5 indexer, local intelligence orchestration, and redacted `tracing` buffer. *(Integration suites in [crates/docintel-core/tests/](../crates/docintel-core/tests/) cover offline isolation, real scans, crash recovery, security threats, visual readability roundtrip, and 351-page book acceptance.)* |
| **`docintel-ffi`** | [api.rs](../crates/docintel-ffi/src/api.rs), [ai_bridge.rs](../crates/docintel-ffi/src/ai_bridge.rs), [guard.rs](../crates/docintel-ffi/src/guard.rs), [ocr_bridge.rs](../crates/docintel-ffi/src/ocr_bridge.rs), [reconstruct_bridge.rs](../crates/docintel-ffi/src/reconstruct_bridge.rs) | `88` FRB v2 `pub` / `pub async` endpoints + `StreamSink` progress streams wrapped in `catch_unwind` panic isolation (`PANIC_CAUGHT` redaction). |
| **`docintel-bench`** | [crates/docintel-bench/src/lib.rs](../crates/docintel-bench/src/lib.rs), [fidelity_bench.rs](../crates/docintel-bench/src/fidelity_bench.rs), `examples/` | Criterion benchmarks & profiling runners (`stage2_preprocess_bench`, `stage3_bench`, `stage4_efficiency_bench`, `stage8_profile`, `stage8_ep_bench`, `stage8_ocr_pool_bench`, `stage8_stress_bench`, `stage14_fidelity_bench`, `v2_large_pdf_bench`). |

---

## 5. Flutter Application Deep Dive (`app/lib/`)

### 5.1 Bootstrap, Navigation, Platform Channels & Themes
- **Bootstrap & Deep Links ([main.dart](../app/lib/main.dart), [app.dart](../app/lib/app.dart), [file_open_service.dart](../app/lib/core/platform/file_open_service.dart)):** Parses CLI args, hydrates persisted `AppSettingsState` + `ProcessingProfile`, listens on `MethodChannel('dev.docintel/file_open')` for OS "Open With DocIntel" files, rejects UNC/remote paths, imports into workspace storage, and navigates directly to `/library/viewer`.
- **Navigation ([app_destinations.dart](../app/lib/core/navigation/app_destinations.dart), [app_router.dart](../app/lib/core/navigation/app_router.dart), [adaptive_scaffold.dart](../app/lib/core/navigation/adaptive_scaffold.dart)):** Uses `StatefulShellRoute.indexedStack` across `Library` (`Ctrl/Cmd+1`), `Batch Queue` (`Ctrl/Cmd+2`), `Models` (`Ctrl/Cmd+3`), `Settings` (`Ctrl/Cmd+4`), and `OCR & Convert` (`Ctrl/Cmd+5`), plus `/library/viewer`, switching cleanly between mobile `NavigationBar` and desktop `NavigationRail` + `MenuBar` (`File`, `Navigate`, `Privacy`), global `Offline Lock` pill, and theme toggle.
- **Drag-and-Drop & Widgets ([core/widgets/](../app/lib/core/widgets/)):** `DesktopFileDropBridge` ([adaptive_drop_zone.dart](../app/lib/core/widgets/adaptive_drop_zone.dart)) on `MethodChannel('dev.docintel/file_drop')`, `SynchronizedComparisonView`, `OcrUncertaintyIndicator`, and `ZeroEgressQuickstartCard`.
- **Theming ([core/theme/](../app/lib/core/theme/)):** Light/Dark/System themes, High Contrast, 3 accent palettes (`Slate Indigo`, `Emerald Privacy`, `Warm Sepia`), and Warm Paper Sepia reader mode.

### 5.2 Feature Modules

| Feature | Files | Key Capabilities |
|---|---|---|
| **FFI & Config Facade** | [docintel_ffi_service.dart](../app/lib/core/ffi/docintel_ffi_service.dart), [processing_profile_controller.dart](../app/lib/core/settings/processing_profile_controller.dart), [app_settings_controller.dart](../app/lib/core/settings/app_settings_controller.dart) | Singleton native library loader (`Frameworks/` on Apple, executable dir on Desktop), `effectiveDeviceTier`, `88` typed FFI wrappers, and reactive SQLite-backed `ProcessingProfile` & `AppSettings` notifiers. |
| **Library** | [library_screen.dart](../app/lib/features/library/library_screen.dart), [library_controller.dart](../app/lib/features/library/library_controller.dart) | High-DPI poster cover cards, `Indexed` / `OCR Pending` status pills, inline OCR readiness banner (offline bundle import + 1-click starter pack setup), FTS5 full-text search with exact page jump, tag editor/filter, multi-select batch bar (`Batch OCR`, `Merge`, `Export MD`, `Delete`), PDF split/merge dialogs, and `ZeroEgressQuickstartCard`. |
| **Document Viewer** | [document_viewer_screen.dart](../app/lib/features/viewer/document_viewer_screen.dart), [document_viewer_controller.dart](../app/lib/features/viewer/document_viewer_controller.dart), [rgba_image_decoder.dart](../app/lib/features/viewer/rgba_image_decoder.dart) | Progressive 72→150/300 DPI tiled rendering + image doc mode; thumbnails & outlines; `Ctrl+F` in-doc find; Highlight/Note/Ink/Box + permanent Redact Brush; rotate/reorder/extract/delete/metadata/export; unified right icon-rail drawer (`Inspector / OCR`, `Reconstruct & Diff`, `Local AI & Split`, `Annotations`, `Outline`); **3-Mode Viewer (`Original Scan` \| `Enhanced Scan` \| `Clean Digital`)** with Stream-A `#FFFFFF` `3 Tr` selectable words & projective `<2px` OCR/layout/figure/table diagnostic overlays; Split Diff Canvas with bidirectional hover highlight sync; CSV/TSV/XLSX table export. |
| **OCR & Convert** | [ocr_convert_screen.dart](../app/lib/features/ocr_convert/ocr_convert_screen.dart), [ocr_convert_controller.dart](../app/lib/features/ocr_convert/ocr_convert_controller.dart) | Dedicated workspace for Full PDF, Single Page, Selected Pages, Single/Multiple Images / Multi-page TIFF (combined or per-file PDFs), and Folder Batch handoff; full `ProcessingProfile` preset/custom editor, languages, DPI, photo-safe restoration toggles, Clean Digital vs `"Preserve Original Scan"` overlay, and companion TXT/DOCX/MD/JSON/CSV/TSV/XLSX/Figure outputs. |
| **Batch Queue** | [batch_screen.dart](../app/lib/features/batch/batch_screen.dart), [batch_ocr_centre_panel.dart](../app/lib/features/batch/batch_ocr_centre_panel.dart), [batch_ocr_centre_controller.dart](../app/lib/features/batch/batch_ocr_centre_controller.dart), [batch_restoration_controller.dart](../app/lib/features/batch/batch_restoration_controller.dart) | Hosted tabs for **Batch OCR Centre** (persistent SQLite queue, pause/resume/cancel/retry/remove, ETA & throughput, open output folder, export JSON report) and **Scan Restoration Studio** (synchronized before/after split slider, Sauvola/Gamma/Sharpen/perspective controls, PDF page range restoration). |
| **Models** | [models_screen.dart](../app/lib/features/models/models_screen.dart), [models_controller.dart](../app/lib/features/models/models_controller.dart) | Hardware capability & live OCR readiness card (PaddleOCR ONNX / Tesseract auto-discovery), curated Apache-2.0 starter packs with live download progress + immediate 1-click download when `Offline Lock` is unlocked, offline `.onnx`/bundle import with local SHA-256 verification, trusted Ed25519 key enrollment, and rollback. |
| **Settings** | [settings_screen.dart](../app/lib/features/settings/settings_screen.dart), [processing_profile_panel.dart](../app/lib/features/settings/processing_profile_panel.dart) | Persisted theme/High Contrast/palettes/Sepia Reader Mode, `Offline Lock`, `ProcessingProfile` preset & parameter editor, preferred AI execution provider (`auto`/`cpu`/`directml`/`coreml`/`xnnpack`), **1-second EP Micro-Benchmark**, cache telemetry + Clear Cache, and zero-egress audit badges. |

---

## 6. Native Platform Runners, Pinned Binaries & CI/CD

### 6.1 Pinned Native Libraries ([native_deps.lock.json](../native_deps.lock.json), [fetch_native_deps.py](../scripts/fetch_native_deps.py))
All prebuilt native dependencies are version-pinned and SHA-256 verified (including extracted libraries and ORT sidecars):
- **PDFium (`chromium/8206`):** `android-arm64-v8a`, `android-x86_64`, `ios-arm64`, `windows-x86_64`, `linux-x86_64`, `macos-universal`.
- **ONNX Runtime (`1.23.2`):** `android-arm64-v8a`, `android-x86_64`, `windows-x86_64` (+ `onnxruntime_providers_shared.dll`), `linux-x86_64` (+ `libonnxruntime_providers_shared.so`), `macos-arm64`, `macos-x86_64` (plus iOS Podspec/CPU fallback metadata).

### 6.2 Platform Integration Highlights
- **Windows ([app/windows/runner/](../app/windows/runner/)):** `WM_DROPFILES` drop forwarding, CMake bundling of `docintel_ffi.dll`, `pdfium.dll`, `onnxruntime.dll`, and `onnxruntime_providers_shared.dll`, plus Inno Setup file associations (`.pdf`, `.png`, `.jpg`, `.tiff`, `.webp`) in CI.
- **Linux ([app/linux/runner/](../app/linux/runner/)):** GTK `gtk_drag_dest_set` drop handler + `G_APPLICATION_HANDLES_OPEN`, `$ORIGIN` RPATH bundling, `.desktop` MIME associations.
- **macOS & iOS ([app/macos/](../app/macos/), [app/ios/](../app/ios/), [stage_apple_frameworks.sh](../scripts/stage_apple_frameworks.sh)):** macOS App Sandbox omitting `com.apple.security.network.client` (`ADR-011`), `NSDraggingDestination`, `CFBundleDocumentTypes` handlers, and Xcode `Frameworks/` discovery; iOS static `-force_load libdocintel_ffi.a` + `LSSupportsOpeningDocumentsInPlace` + `BGTaskScheduler` IDs.
- **Android ([app/android/](../app/android/)):** `minSdk` 28+, `arm64-v8a` + `x86_64` `jniLibs` staging, `FOREGROUND_SERVICE_DATA_SYNC`, `allowBackup=false`, zero `INTERNET` permission.

### 6.3 CI/CD Workflows & Verification Scripts
- **Workflows ([.github/workflows/](../.github/workflows/)):**
  - [ci.yml](../.github/workflows/ci.yml): Multi-OS (`ubuntu-24.04`, `windows-latest`, `macos-15`) Rust `fmt`/`clippy`/`test`/FFI build, Flutter `analyze`/`test`, coverage gates, `cargo-deny`, offline network-namespace isolation (`unshare -n`), SBOM/notice audit, and Stage 14 `fidelity-qa-gates` (8-genre fidelity, PDFium roundtrip, 351-page book, batch crash recovery, and release scalability benchmarks).
  - [build-platforms.yml](../.github/workflows/build-platforms.yml): Standalone build matrix across all 5 OSes (Windows Inno Setup `.exe`, Linux `.deb`, macOS `.dmg`, iOS `.xcarchive.tar.gz`, Android `.apk`/`.aab`).
  - [release.yml](../.github/workflows/release.yml): SBOM policy + notice parity, signing verification, SHA-256 checksums, and GitHub Release publication on `v*.*.*` tags.
- **`11` Automation Scripts ([scripts/](../scripts/)):** `fetch_native_deps.py`, `generate_sbom.py`, `prepare_release_assets.py`, `verify_platform_matrix.py`, `verify_requirements_traceability.py`, `verify_signing_workflow.py`, `verify_release_install.py`, `check_coverage_gate.py`, `stage_apple_frameworks.sh`, `verify_offline_isolation.sh`, `verify_offline_isolation.ps1`.

---

## 7. Governance, Empirical Performance & `v2.1.0` Quality Status

- **Governance & Antigravity Environment:** [AGENTS.md](../AGENTS.md), [GEMINI.md](../GEMINI.md), [AGENT_GUIDE.md](../AGENT_GUIDE.md), [ROADMAP.md](../ROADMAP.md), [PROJECT_STATUS.md](../PROJECT_STATUS.md), [SUBPHASE_TRACKER.md](../SUBPHASE_TRACKER.md) (Stages `0`–`14` verified), [REQUIREMENTS.md](../REQUIREMENTS.md), append-only [TODO.md](../TODO.md) & [CHANGELOG.md](../CHANGELOG.md), `.agents/rules/*.md`, and `.agents/skills/*/SKILL.md` skills.
- **Empirical Release Benchmarks ([PERFORMANCE.md](../PERFORMANCE.md)):**
  - `351`-page PDF extract in `22.49 ms` (`open_calls = 1`, `12.87 MB` RSS); `120`-page Tier A stress peak RSS `15.52 MB` (`<= 450 MB` cap).
  - A4 `150 DPI` pure-Rust restoration pipeline (incl. cylindrical dewarp, bleed suppression & variance-gated deblur) in `206.13 ms <= 250 ms` (`34.72 MB` RSS, `0.000°` residual deskew, `98.9%` `#FFFFFF` background `254.68 / 255`, `SSIM 0.9895`, `PSNR 5.29 -> 33.37 dB`, live ONNX OCR `CER < 0.015`).
  - **Multi-Threaded Page OCR & ORT Session Pool (`stage8_ocr_pool_bench` `--release`, 24 A4 150 DPI pages):** Sequential `5121.65 ms` -> Parallel pooled `1312.09 ms` (**`3.90x` speedup**, `18.29 pages/s`, warm cache `1120.69 ms`, **`51.16 MB` peak RSS <= 450 MB Tier A cap**).
  - **Stage 14 Multi-Genre Fidelity Corpus (`stage14_fidelity_bench` `--release`, 8 genres):** `mean_layout_iou = 1.0000`, `mean_cer = 0.0058`, `mean_ssim = 0.9646`, `mean_lpips_proxy = 0.0242`, `max_coord_error_px = 0.450 px < 2px`, `646.17 ms` total across all 8 genres (`book`, `research_paper`, `form`, `invoice`, `multi_column`, `scanned_pdf`, `camera_capture`, `low_quality_scan`), **`23.12 MB` peak RSS <= 450 MB Tier A cap**.
  - `stage4_351p_book_acceptance`, `visual_roundtrip_qa` & `fidelity_qa_gates`: Full `351/351`-page Clean Digital Book PDF + HTML5 + DOCX streaming (`0` full-page `#1 Figure` leaks, clean `#FFFFFF` visual parity, PDFium margin/clipping & stroke-contour readability guards, optional live `PP-OCRv4` `re-OCR` `CER < 0.05`, and automated negative controls for `18%` right-shift, truncation, missing figures, and collisions).
- **Verified `v2.1.0` QA & Security Matrix (2026-12-16):**
  - **Full QA Gate (`python .agents/skills/qa-perf-verifier/scripts/run_qa_perf_gate.py --suite full`):**
    - `offline_network_isolation`: `2/2` passed
    - `cargo deny --offline check`: `advisories ok, bans ok, licenses ok, sources ok`
    - `cargo fmt --all -- --check` & `cargo clippy --workspace --all-targets -- -D warnings`: `0` issues
    - `cargo test --workspace --locked`: `330/330` passed across `22` test binaries + `11` doc-test harnesses (`0` failed, `0` ignored)
    - `flutter analyze`: `0` issues
    - `flutter test --timeout 30s`: `123/123` passed (`0` failed)
  - **SBOM & Release Matrix (`v2.1.0`):** `384` CycloneDX components / `385` SPDX packages / `685` relationships (`0` policy violations), `verify_signing_workflow.py` ok, `verify_platform_matrix.py` `5/5` passed, `verify_requirements_traceability.py` `87/87` passed, `verify_release_install.py --test-local-clean-env` ok, and [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) synchronized.

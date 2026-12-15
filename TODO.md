# Project TODO & Known Issues (`TODO.md`)

> **APPEND-ONLY POLICY:** Never delete or overwrite historical entries in this file. Record completions, status changes, or corrections as new dated additions below.

---

## 2026-12-13 — Stage 0 Baseline (Subphase `0.3.5`)

- [ ] `[ENV-001]` Add `C:\flutter\bin` to Windows user `PATH` (currently off-PATH; Flutter `3.44.6` / Dart `3.12.2` verified at `C:\flutter\bin`). Needed before Stage `1.2`.
- [ ] `[ENV-002]` Install Visual Studio 2022 C++ Build Tools ("Desktop development with C++") and Rust target `x86_64-pc-windows-msvc` for local Windows desktop Flutter + Rust FFI builds. Needed before Stage `1.2`.
- [ ] `[ENV-003]` Install Android SDK/NDK locally if local Android device builds are desired (otherwise verified on GitHub Actions `ubuntu-24.04` runner).
- [ ] `[GOV-001]` Configure remote GitHub repository (`git remote add origin <url>`) and enable branch protection rules per `.github/BRANCH_PROTECTION.md`.
- [ ] `[STAGE-1]` Begin Stage 1 (`1.1.1`: Cargo workspace & 11 crate skeletons + `deny.toml`) upon explicit user approval of Stage 0 completion.

## 2026-12-13 — Subphase `1.4.1`

- [ ] `[ENV-004]` Enable Windows Developer Mode (`start ms-settings:developers`) so Flutter Windows builds with plugins (`path_provider`, `file_selector`) can create symlinks (noticed during `flutter pub add` in `1.4.1`).

## 2026-12-13 — Subphase `1.5.2`

- [ ] `[SEC-001]` Evaluate prebuilt OpenSSL (`OPENSSL_DIR`) or Strawberry Perl in CI if page-level `--features sqlcipher` builds are enabled on Windows/Linux (`sqlcipher-src` carries `WTFPL` in Cargo metadata; pure-Rust AES-256-GCM `SealedDatabaseSession` is the verified default per `ADR-010`).
- [ ] `[ENV-005]` Connect `SecureKeyProvider` to OS secure storage plugins (`flutter_secure_storage` / DPAPI / Keychain / Keystore / Secret Service) when wiring user unlock flows in Stage `7.8`.

## 2026-12-13 — Subphase `2.4.1`

- [ ] `[ENV-006]` Enable `cargo-llvm-cov` coverage enforcement on Linux/macOS/Windows-MSVC CI runners in Stage `9.3` (local Windows `stable-x86_64-pc-windows-gnu` toolchain lacks `profiler_builtins`).


## 2026-12-14 — Subphase `10.3.1`

- [ ] `[SBOM-001]` Update `scripts/generate_sbom.py::load_native_components()` to read `native_deps.lock.json` under `artifacts.{pdfium,onnxruntime}.targets` (`sha256` / `archive_sha256`) and re-sync `THIRD_PARTY_NOTICES.md` during Subphase `10.7.1`.


## 2026-12-14 — Subphase `10.7.1`

- [x] `[SBOM-001]` Resolved in Subphase `10.7.1`: `scripts/generate_sbom.py::load_native_components()` now reads `native_deps.lock.json` under `artifacts.{pdfium,onnxruntime}.targets` (`sha256` / `lib_sha256` / `archive_sha256`) with explicit `PODSPEC_OPT_GRACEFUL_CPU_FALLBACK` skip and fail-closed violation reporting; regenerated `THIRD_PARTY_NOTICES.md` and SBOMs (`382` CycloneDX components / `383` SPDX packages incl. `11` pinned native binaries, `0` policy violations).

## 2026-12-14 — Stage `v2-0` Multi-Agent Audit Backlog (Subphase `v2-0.1.1`)

- [ ] `[V2-P0-1]` Fix false `Handwriting suspected` on full-page scanned `BlockKind::Figure` in `crates/docintel-ffi/src/api.rs::inspect_pdf_page_processing` and report explicit scanned-page OCR status (`v2-1.1.1`).
- [ ] `[V2-P0-2]` Eliminate full-PDF memory duplication and `O(N)` 351x PDFium re-opens during import/render/inspect; honor `DeviceTier` `TileCache` and desktop page caps (`v2-1.2.1`).
- [ ] `[V2-P0-3]` Fix native window titles (`DocIntel`), stacked `Library` `AppBar`/chrome in Viewer, developer platform chips & duplicate lists in Library, `pageIndex` search jump, delete confirmations, image-doc viewing, and `pickExportSavePath()` for Export/Extract (`v2-1.3.1`).
- [ ] `[V2-P0-4]` Bridge `docintel-models` ↔ `docintel-ocr::LocalOcrModelRegistry` and wire Run OCR, live progress/cancel, searchable PDF export, and FTS5 re-indexing over FFI & UI so scanned PDFs index all pages (`v2-2.1.1`, `v2-2.2.1`).
- [ ] `[V2-P0-5]` Expose hardware/EP probe, streaming model downloads, PDF-page restoration, `docintel-reconstruct` (DOCX/PDF/MD/diff), and `docintel-ai` (summarize/classify/KV/translate) + PDF merge/split over FFI and build cohesive Models/Restoration/Reconstruct/AI UI studios (`v2-3.1.1`..`v2-4.2.1`).
- [ ] `[V2-P0-6]` Fix macOS/iOS executable-relative `Frameworks/` discovery (`docintel-pdf`, `docintel-ai`, `docintel_ffi_service.dart`) and Xcode `libdocintel_ffi.a` / `pdfium.framework` embedding (`v2-6.1.1`).
- [ ] `[V2-P1-1]` Modernize Viewer toolbar (single grouped row, editable `[Page]/N` jump, Fit Width/Page, `Ctrl+F`, compact rail, macOS `Cmd` shortcuts), responsive Library grid/thumbnails, and expanded `SettingsScreen` (`v2-5.1.1`, `v2-5.2.1`).
- [ ] `[V2-P1-2]` Resolve Android `x86_64` ABI/lockfile parity, pin extracted Linux/macOS ORT SHA-256s, expand `deny.toml` lower-level net bans, enforce ORT sidecar CI checks, record Android/macOS sandbox vs opt-in download ADR, and align `1.0.0` manifests + `--build-name`/`--build-number` (`v2-6.2.1`).

## 2026-12-14 — Subphase `v2-1.1.1`

- [x] `[V2-P0-1]` Resolved in Subphase `v2-1.1.1`: `inspect_pdf_page_processing` now skips `BlockKind::Figure` regions during handwriting morphology analysis and reports `"Scanned page — OCR pending (no embedded text layer)"` cleanly in Rust FFI and `DocumentViewerScreen`.

## 2026-12-14 — Subphase `v2-1.2.1`

- [x] `[V2-P0-2]` Resolved in Subphase `v2-1.2.1`: added zero-`unsafe` pooled `PdfDocument<'static>` LRU worker in `docintel-pdf::engine`, single-pass `extract_document_text`, shared-buffer `open_shared_bytes` / `export_pdf_to_path`, streaming 64 KiB `sha256_file` blob deduplication in `docintel-storage`, dynamic `TileCache::resize_for_tier` (`96/256/512 MiB`), hardware-probed `DeviceTier` resolution (`get_probed_device_tier` / `DocIntelFfiService.effectiveDeviceTier`), session path reuse + mutation invalidation, and `v2_large_pdf_bench` before/after logging (`658.89 -> 21.22 ms` **31.05x** on 351 pages).

## 2026-12-14 — Subphase `v2-1.3.1`

- [x] `[V2-P0-3]` Resolved in Subphase `v2-1.3.1`: updated Windows/Linux/macOS native window titles to `DocIntel`, suppressed stacked `Library` shell `AppBar` in `/library/viewer`, removed developer OS chips and duplicate `Selected Local Documents` cards on `LibraryScreen`, routed FTS5 search hits to `hit.pageIndex`, added delete confirmation `AlertDialog`, enabled native image-document viewing (`PNG`/`JPEG`/`WebP`/`.blob` magic-byte sniff via `encodedImageFileDecoderProvider`), and wired `FilePickerService.pickExportSavePath()` into Export & Extract dialogs.

## 2026-12-14 — Subphase `v2-2.1.1`

- [ ] `[V2-P0-4]` Partial milestone (`v2-2.1.1` backend & FFI completed; `v2-2.2.1` Flutter OCR UI remaining): bridged `docintel-models::LocalModelCatalog` into `docintel-ocr::LocalOcrModelRegistry` + `PaddleOcrEngine` (w/ Tesseract CLI fallback) in `crates/docintel-ffi/src/ocr_bridge.rs`, exposed `get_ocr_engine_status`, `ocr_pdf_page`, `stream_ocr_library_document`, and `export_searchable_pdf` with FRB v2 Dart/Rust bindings (`DocIntelFfiService`), and verified offline ONNX + FTS5 indexing + `3 Tr` searchable PDF exports end-to-end across Rust and live `docintel_ffi.dll` Dart tests. Remaining in `v2-2.2.1`: wire Run OCR / Streaming OCR progress & Searchable PDF export controls into `LibraryScreen` & `DocumentViewerScreen`.

## 2026-12-14 — Subphase `v2-2.2.1`

- [x] `[V2-P0-4]` Fully resolved (`v2-2.1.1` + `v2-2.2.1`): wired `Run OCR`, live streaming progress/cancel (`library-ocr-progress-card`), `Searchable PDF` save-path export, and accurate `X / N indexed · P pending OCR` badge in `LibraryScreen`/`LibraryController`, plus single-page OCR (`OCR Page`), full-document streaming OCR (`OCR All`), `Searchable PDF`, missing-model diagnostics, and recovered OCR text + FTS5 card in `DocumentViewerScreen`/`DocumentViewerController`.

## 2026-12-14 — Subphase `v2-3.1.1`

- [ ] `[V2-P0-5]` Partial milestone (`v2-3.1.1` Model onboarding & EP status completed; `v2-3.2.1`..`v2-4.2.1` remaining): exposed `probe_hardware_capabilities`, `list_curated_starter_packs`, `compute_file_sha256`, and `stream_download_verified_model_bundle` (with `StreamSink::add_error` forwarding and `cancel_job` support) via `docintel-ffi` + FRB v2, and redesigned `ModelsController`/`ModelsScreen` to surface live `DeviceTier` / EP / OCR readiness, curated starter packs with `Recommended` / `Installed` indicators, live streaming HTTPS download progress & cancel controls, and auto-hashed single-`.onnx` import with `FfiModelPackageKind` selection.

## 2026-12-14 — Subphase `v2-3.2.1`

- [ ] `[V2-P0-5]` Partial milestone (`v2-3.2.1` Scan Restoration Studio completed; `v2-4.1.1`..`v2-4.2.1` remaining): added `rectify_manual_perspective` 4-point DLT homography support in `docintel-image`, exposed `FfiNormalizedQuad`, `FfiRestorationTuning`, `FfiRestoredPdfResult`, `restore_scan_preview_tuned`, `export_restored_pdf`, and `stream_image_batch_restoration_tuned` via `docintel-ffi` + FRB v2, built the unified Scan Restoration Studio in `BatchController`/`BatchScreen` (PDF page navigation & DPI selector, debounced auto-updating Before/After split preview, Sauvola/gamma/sharpen sliders + Manual Perspective Quad controls, configurable image/PDF save-path exports + optional Library re-import), and wired both PDF & image launch actions from `LibraryScreen` and `DocumentViewerScreen`.


## 2026-12-14 — Subphase `v2-4.1.1`

- [ ] `[V2-P0-5]` Partial milestone (`v2-4.1.1` Document Reconstruction UI completed; `v2-4.2.1` Local AI & PDF Merge/Split UI remaining): added zero-network reconstruction orchestration in `crates/docintel-ffi/src/reconstruct_bridge.rs`, exposed `reconstruct_document_preview` and `export_reconstructed_document` (`DOCX`, `ReconstructedPdf`, `Markdown`, `DiffJson`) over `docintel-ffi` + FRB v2 (`DocIntelFfiService`), and integrated the **Reconstruct & Diff** panel (`Diffs`/`Markdown`/`JSON` subviews, SSIM/PSNR/text-similarity/provenance metrics, clickable span overlays, `Comments`/`OFL Fonts` toggles, save-path exports) into `DocumentViewerController` & `DocumentViewerScreen`.


## 2026-12-14 — Subphase `v2-4.2.1`

- [x] `[V2-P0-5]` Fully resolved (`v2-3.1.1`..`v2-4.2.1`, completing Stage `v2-4`): added offline Local AI orchestration (`crates/docintel-ffi/src/ai_bridge.rs` + `LocalDatabase::get_indexed_pages_text` in `docintel-storage`), exposed `analyze_document_local_ai`, `merge_pdf_documents_ffi`, and `split_pdf_document_ffi` over `docintel-ffi` + FRB v2 (`DocIntelFfiService`), built Viewer **Local AI & Split** panel (`_LocalAiAndSplitPanel` w/ category, extractive summary, KV table, glossary translation, page-citation jumps, chunked PDF split), and added multi-PDF merge & per-doc split dialogs in `LibraryController`/`LibraryScreen`.


## 2026-12-14 — Subphase `v2-5.1.1`

- [ ] `[V2-P1-1]` Partial milestone (`v2-5.1.1` Viewer UX modernization completed; `v2-5.2.1` Library grid & expanded Settings remaining): exposed pooled `search_pdf_document_text` (PDFium + SQLite `ocr_fts` fallback) over `docintel-ffi` + FRB v2, grouped the desktop Viewer toolbar into a single clean row at `1280px+` (`viewer-toolbar-single-row` + `viewer-page-tools-menu-button`), added editable `[Page]/N` jump (`Ctrl/Cmd+G`), Fit Width / Fit Page zoom modes, inline in-document Find bar (`Ctrl/Cmd+F`), compact Viewer `NavigationRail`, and dual `Ctrl`/`Cmd` (`meta: true`) shortcuts across desktop UI & comparison views.


## 2026-12-14 — Subphase `v2-5.2.1`

- [x] `[V2-P1-1]` Fully resolved (`v2-5.1.1`..`v2-5.2.1`, completing Stage `v2-5`): added `FfiWorkspaceSettings`, `FfiStorageCacheStats`, `get_workspace_settings`, `save_workspace_settings`, `get_storage_and_cache_stats`, `clear_runtime_caches`, and `render_document_cover_thumbnail` over `docintel-ffi` + FRB v2; implemented responsive `AdaptiveLayout.gridColumns` (1/2/3 cols) Library grid with cached `ui.Image` cover thumbnails and `FontFeature.tabularFigures()` metrics across Library & Viewer; and expanded `AppSettingsController`/`SettingsScreen` with persisted AI EP, OCR DPI/language, export defaults, storage/TileCache stats + Clear action, and verifiable 8-subsystem zero-egress badge.


## 2026-12-14 — Subphase `v2-6.1.1`

- [x] `[V2-P0-6]` Resolved in Subphase `v2-6.1.1`: added executable-relative `Frameworks`/`../Frameworks` + `.framework` binary discovery in `crates/docintel-pdf/src/engine.rs`, `crates/docintel-ai/src/runtime.rs`, and `app/lib/core/ffi/docintel_ffi_service.dart` (with `ExternalLibrary.process(iKnowHowToUseIt: true)` static iOS fallback), created `scripts/stage_apple_frameworks.sh` (`libdocintel_ffi.dylib`, `libpdfium.dylib`, `libonnxruntime*.dylib` on macOS; `pdfium.framework` + `@rpath` Mach-O IDs on iOS), wired Xcode `Stage Apple Native Frameworks` phases and iOS `-force_load libdocintel_ffi.a` + `-framework Security -framework CoreFoundation -lc++` into `app/{macos,ios}` configs, and added CI archive/FFI verification in `.github/workflows/build-platforms.yml` & `scripts/verify_platform_matrix.py`.


## 2026-12-14 — Subphase `v2-6.2.1`

- [x] `[V2-P1-2]` Resolved in Subphase `v2-6.2.1` (completing Stage `v2-6`): added verified `android-x86_64` PDFium archive+extracted digests and `--platform android-all` multi-ABI jniLibs staging in `native_deps.lock.json` / `scripts/fetch_native_deps.py` / `build-platforms.yml` / `verify_release_install.py`; pinned extracted SHA-256 & `providers_shared` sidecar SHA-256 digests for `linux-x86_64`, `macos-arm64`, `macos-x86_64`, and `windows-x86_64` ORT binaries; expanded `deny.toml` lower-level TLS/socket/HTTP2/WebSocket crate bans strictly behind `docintel-models`; recorded `ADR-011` in `DECISIONS.md`; aligned all manifests, workflows, SBOMs, `THIRD_PARTY_NOTICES.md`, and CI `--build-name`/`--build-number` + ORT sidecar checks to `1.0.0`.


## 2026-12-14 — Subphase `v2-7.1.1` (`1.0.0` GA Sign-Off)

- [x] Final GA Sign-Off (`v2-7.1.1`): completed independent Principal Architecture Review (`1329a3dd`) and resolved all 3 concrete blockers (`[BLOCKER-1]` removed deprecated `nnapi` EP per `ADR-006` and wired `preferredEp`/`defaultOcrDpi`/`defaultOcrLanguages`/`defaultExportFormat` into Rust FFI OCR, `LibraryController`, `DocumentViewerController`, and `_ExportDocumentDialog`; `[BLOCKER-2]` tarred `docintel-${VER}-ios-arm64.xcarchive.tar.gz` directly in CI upload and verified `pdfium.framework/pdfium`; `[BLOCKER-3]` updated `PROJECT_STATUS.md` current state & `SBOM.md` `1.0.0` inventory). Logged `--release` GA benchmarks in `PERFORMANCE.md` and verified clean-env native DLL load, `205/205` Rust tests, `86/86` Flutter tests, and `87/87` `REQ-*` traceability.


## 2026-12-14 — Roadmap `v1.1` Backlog (`v1.1-0.1.1`)

- [x] `[V1.1-0]` Create 10-subphase `v1.1` technical roadmap & tracker (`Stages v1.1-0`..`v1.1-4`) and fix `BatchRestorationController.removeFileAt` to dispose `_liveBefore`/`_liveAfter` immediately when removing the currently inspected file (`v1.1-0.1.1`).
- [ ] `[V1.1-1]` Implement native OS file drag-and-drop platform senders on Windows (`WM_DROPFILES`), Linux (`gtk_drag_dest_set`), and macOS (`NSDraggingDestination`) wired to `dev.docintel/file_drop` (`v1.1-1.1.1`).
- [ ] `[V1.1-2]` Register OS "Open With DocIntel" file associations (`Info.plist`, Inno `.iss`, `docintel.desktop`) and CLI/OS file deep-link routing straight into `DocumentViewerScreen` (`v1.1-1.2.1`).
- [ ] `[V1.1-3]` Implement true permanent PDF PII redaction (`lopdf` text operator stripping + opaque black burn-in + `apply_pdf_redactions` FFI + Viewer Redact Brush tool) (`v1.1-2.1.1`).
- [ ] `[V1.1-4]` Add Structured Table CSV / TSV / OOXML XLSX export (`docintel-reconstruct` + `docintel-ffi`) and Multi-Document Batch OCR Queue in `LibraryScreen` via `BoundedJobScheduler` (`v1.1-2.2.1`).
- [ ] `[V1.1-5]` Add 1-second offline Hardware EP Micro-Benchmark (`run_ep_micro_benchmark` FFI via `EpWarmupSpec`) + interactive latency card inside `SettingsScreen` (`v1.1-2.3.1`).
- [ ] `[V1.1-6]` Upgrade `LibraryScreen` to high-DPI poster cover cards, hover states, compact status pills, multi-select batch toolbar, and 3-step **Zero-Egress Quickstart** empty states across `LibraryScreen` & `ModelsScreen` (`v1.1-3.1.1`).
- [ ] `[V1.1-7]` Consolidate Viewer right-pane panels into a unified icon-rail drawer (`Inspector`, `OCR`, `Reconstruct & Diff`, `Local AI & Split`) + interactive **Split-Screen Side-by-Side Diff Canvas** reusing `SynchronizedComparisonView` (`v1.1-3.2.1`).
- [ ] `[V1.1-8]` Add SQLite-persisted Theme Accent Palettes (`Slate Indigo`, `Emerald Privacy`, `Warm Paper Sepia` Reader Mode) across `AppTheme`, `AppSettingsController`, `SettingsScreen`, and `DocumentViewerScreen` (`v1.1-3.3.1`).
- [ ] `[V1.1-9]` Complete `v1.1` Independent Architecture & WCAG Review, benchmarks, `1.1.0` manifest/SBOM alignment, and release sign-off (`v1.1-4.1.1`).


## 2026-12-14 — Subphase `v1.1-1.1.1`

- [x] `[V1.1-1]` Resolved in Subphase `v1.1-1.1.1` (completing Phase `v1.1-1.1`): implemented native OS file drag-and-drop platform senders on Windows (`WM_DROPFILES`, `ChildDropWindowProc`, `"shell32.lib"`), Linux (GTK `gtk_drag_dest_set`, `on_drag_data_received`), and macOS (`NSDraggingDestination` `[.fileURL]`, `performDragOperation`) calling `MethodChannel('dev.docintel/file_drop')` `dropFiles`; hardened `DesktopFileDropBridge` in `app/lib/core/widgets/adaptive_drop_zone.dart` (`file://` URI decoding with UNC host rejection, Windows separator normalization + dedup, directory filtering); verified via `MethodChannel` test in `app/test/core/adaptive_ux_test.dart` (`88/88` Flutter) and `scripts/verify_platform_matrix.py` (`5/5`).


## 2026-12-14 — Subphase `v1.1-1.2.1`

- [x] `[V1.1-2]` Resolved in Subphase `v1.1-1.2.1` (completing Stage `v1.1-1`): registered OS "Open With DocIntel" file associations in `app/macos/Runner/Info.plist` (`CFBundleDocumentTypes` PDF/PNG/JPEG/TIFF/WebP/BMP), `.github/workflows/build-platforms.yml` Windows Inno Setup `.iss` (`ChangesAssociations=yes`, `OpenWithProgids`, `"{app}\docintel_app.exe" "%1"`) and Linux `docintel.desktop` (`Exec=/opt/docintel/docintel_app %F`, `MimeType=...`); wired macOS `AppDelegate`/`MainFlutterWindow` (`application(_:open:)` + `consumePendingFiles`) and Linux `G_APPLICATION_HANDLES_OPEN` (`my_application_open`) onto `dev.docintel/file_open`; created shared `normalizeLocalFilePath` + `FileOpenBridge` in `app/lib/core/platform/file_open_service.dart` and wired `main.dart`/`app.dart`/`LibraryController.importFilePath` deep-linking straight into `DocumentViewerScreen`; verified via `file_open_service_test.dart` (`92/92` Flutter), `offline_network_isolation`, and `verify_platform_matrix.py` (`5/5`).


## 2026-12-14 — Subphase `v1.1-2.1.1`

- [x] `[V1.1-3]` Resolved in Subphase `v1.1-2.1.1` (completing Phase `v1.1-2.1`): implemented true permanent black-box PDF PII redaction in `crates/docintel-pdf/src/redaction.rs` (PDFium span safety filtering + overlapping `/Annots` removal + vector text operator counting/stripping + `lopdf::Document::prune_objects()` + opaque `#000000` pixel burn-in on compressed raster pages); exposed `apply_pdf_redactions` over `crates/docintel-ffi/src/api.rs` and regenerated FRB v2 bindings + `docintel_ffi.dll`; wired `ViewerAnnotationTool.redact`, staged canvas overlays, compact scrollable panel, and `_ConfirmRedactionDialog` (burn in-place / save redacted copy) into `DocumentViewerController` & `DocumentViewerScreen`; verified zero-leak raw/decompressed stream & `#000000FF` pixel tests (`208/208` Rust) and Viewer Redact Brush widget test (`93/93` Flutter).


## 2026-12-14 — Subphase `v1.1-2.2.1`

- [x] `[V1.1-4]` Resolved in Subphase `v1.1-2.2.1` (completing Phase `v1.1-2.2`): implemented pure-Rust structured document table export (`CSV`, `TSV`, and ECMA-376 OOXML `.xlsx` with `<mergeCells>`, auto `<cols>`, thin borders, and PKZIP/XML validation) in `crates/docintel-reconstruct/src/table_export.rs`; exposed `FfiReconstructFormat.{CsvTables,TsvTables,XlsxTables}`, `FfiReconstructionReport.table_count`, and multi-document queued offline OCR `stream_batch_ocr_library_documents` (`BoundedJobScheduler`, cooperative cancel, FTS5 indexing) over `crates/docintel-ffi/src/api.rs`; regenerated FRB v2 bindings + rebuilt `docintel_ffi.dll`; wired CSV/TSV/XLSX exports into `DocumentViewerScreen` (`_ReconstructAndDiffPanel` & `_LocalAiAndSplitPanel`) and multi-doc `_BatchOcrQueueDialog` + live `library-batch-ocr-queue-card` into `LibraryController`/`LibraryScreen`; verified `211/211` Rust workspace tests (`27` runners) and `96/96` Flutter tests.


## 2026-12-14 — Subphase `v1.1-2.3.1`

- [x] `[V1.1-5]` Resolved in Subphase `v1.1-2.3.1` (completing Phase `v1.1-2.3` & Stage `v1.1-2`): implemented 1-second hardware Execution Provider micro-benchmark (`OrtRuntime::run_ep_micro_benchmark`) in `crates/docintel-ai/src/runtime.rs` using `EpWarmupSpec`, `benchmark_session_median_ns`, and `evaluate_parity_and_speed_gate` across `CPU`, `DirectML`, `CoreML`, and `XNNPACK` with RAII temp cleanup and 900 ms budget guard; exposed `run_ep_micro_benchmark` (`FfiEpBenchmarkReport`, `FfiEpBenchmarkEntry`) over `crates/docintel-ffi/src/api.rs`, regenerated FRB v2 bindings, and rebuilt `docintel_ffi.dll`; wired `Run 1-Second EP Benchmark`, `Use Fastest (...)`, and `_EpMicroBenchmarkPanel` into `AppSettingsController` & `SettingsScreen`; verified `213/213` Rust workspace tests (`27` runners) and `98/98` Flutter tests.


## 2026-12-14 — Subphase `v1.1-3.1.1`

- [x] `[V1.1-6]` Resolved in Subphase `v1.1-3.1.1` (completing Phase `v1.1-3.1`): built shared responsive 3-step `ZeroEgressQuickstartCard` (`app/lib/core/widgets/zero_egress_quickstart_card.dart`) wired into empty states of `LibraryScreen` and `ModelsScreen`; updated `LibraryController` (`ensureCoverThumbnail` scaled by `devicePixelRatio`, `selectedDocumentIds`, `deleteSelectedDocuments`, `exportSelectedDocumentsMarkdown`); upgraded `LibraryScreen` document items to elevated hover-responsive `_DocumentPosterCard` poster cards with status pills and wired `library-multiselect-bar` (`Batch OCR`, `Merge`, `Export MD`, `Delete`); verified `99/99` Flutter tests, `offline_network_isolation`, `verify_platform_matrix.py` (`5/5`), and `verify_requirements_traceability.py` (`87/87`).



## 2026-12-14 — Subphase `v1.1-3.2.1`

- [x] `[V1.1-7]` Resolved in Subphase `v1.1-3.2.1` (completing Phase `v1.1-3.2`): consolidated `DocumentViewerScreen` right-pane panels behind `_ViewerRightIconRail` (desktop/tablet) and `_CompactDrawerTabStrip` (compact mobile `< 600 px`), added bidirectional hover highlight syncing (`hoveredDiffOrder`) across PDF canvas diff overlays, Reconstruct span cards, Markdown provenance chips, and Split Diff chips, and built `_SplitDiffComparisonPane` wrapping `SynchronizedComparisonView` (Side-by-Side Sync-Zoom, Split Slider, Overlay) against live RAII-managed reconstructed sheet previews in `DocumentViewerController`; verified `flutter analyze` (`0`), `flutter test --timeout 30s` (`100/100`), `offline_network_isolation` (`2/2`), `verify_platform_matrix.py` (`5/5`), `verify_requirements_traceability.py` (`87/87`), and `0` broken links across `54` tracked `.md` files.



## 2026-12-14 — Subphase `v1.1-3.3.1`

- [x] `[V1.1-8]` Resolved in Subphase `v1.1-3.3.1` (completing Phase `v1.1-3.3` & Stage `v1.1-3`): extended `FfiAppSettings` (`accent_palette`, `reader_sepia_enabled`) with SQLite persistence & validation (`normalize_accent_palette`) in `crates/docintel-ffi/src/api.rs`, regenerated FRB v2 bindings, and rebuilt `docintel_ffi.dll`; implemented `AppAccentPalette` (`Slate Indigo`, `Emerald Privacy`, `Warm Paper Sepia`), `DocIntelReaderColors` (`sepiaPaperMatrix`), and `AppTheme.themeFor` across light/dark/high-contrast modes; wired SQLite hydration/persistence in `AppSettingsController` & `DocIntelApp`, added palette selector chips + Warm Paper Sepia Reader Mode switch in `SettingsScreen`, and wired `viewer-reader-sepia-toggle` + `#FAF3E4` paper `ColorFiltered` tint in `DocumentViewerScreen`; verified `cargo fmt`/`clippy -- -D warnings`/`deny --offline` ok, `213/213` Rust workspace tests (`27` runners), `flutter analyze` (`0`), `flutter test --timeout 30s` (`104/104` incl. live-DLL FFI persistence, cold-restart settings, viewer sepia toggle & WCAG `textContrastGuideline` light/dark tests across all 3 palettes), `verify_platform_matrix.py` (`5/5`), `verify_requirements_traceability.py` (`87/87`), and `0` broken links across `54` tracked `.md` files.



## 2026-12-14 — Subphase `v1.1-4.1.1` (`v1.1.0` GA Sign-Off)

- [x] `[V1.1-9]` Resolved in Subphase `v1.1-4.1.1` (completing Phase `v1.1-4.1` & `v1.1.0`): Independent `v1.1` Release Reviewer subagent returned `PASS` (`0` BLOCKER/HIGH); resolved 1 MEDIUM (removed `.bmp` from `FileOpenBridge` & macOS `Info.plist`) and 1 LOW (`WM_FONTCHANGE` null guard in `flutter_window.cpp`); aligned all `1.1.0` manifests/workflows/SBOMs (`Cargo.toml`, `Cargo.lock`, `crates/docintel-types/src/lib.rs`, `app/pubspec.yaml` `1.1.0+2`, `app_info.dart`, `Runner.rc`, `build-platforms.yml`, `release.yml`, `generate_sbom.py`, `prepare_release_assets.py`, `verify_platform_matrix.py`, `SBOM.md`, `THIRD_PARTY_NOTICES.md`); recorded `1.1.0` `docintel-bench` release benchmarks in `PERFORMANCE.md`; verified `cargo fmt`/`clippy -- -D warnings`/`deny --offline` ok, `213/213` Rust across `27` runners, `flutter analyze` (`0`), `flutter test --timeout 30s` (`104/104`), `generate_sbom.py --check-policy --check-notices` (`384` components, `0` violations), `verify_signing_workflow.py` ok, `verify_release_install.py --test-local-clean-env` ok, `verify_platform_matrix.py` (`5/5`), `verify_requirements_traceability.py` (`87/87` `APPROVED`), and `0` broken links across `54` tracked `.md` files.

### Deferred Post-`v1.1.0` Low-Priority Enhancements (from `v1.1-4.1.1` Independent Review)
- [ ] `[V1.1-LOW-2]` Scope Library poster card `Indexed`/`OCR Pending` status pills (`app/lib/features/library/library_screen.dart`) per individual document page status instead of workspace aggregate counts.
- [ ] `[V1.1-LOW-3]` Render Split-Diff "After" comparison pane (`app/lib/features/viewer/document_viewer_controller.dart`) from rasterized `FfiReconstructExportResult` PDF pages in addition to synthesized Markdown/highlight layout sheets.
- [ ] `[V1.1-LOW-4]` Route unimported `SelectedDocumentFile` `Open Viewer` shortcut (`app/lib/features/library/library_screen.dart`) through `importFilePath` consistently and propagate pre-probe errors cleanly in `BatchRestorationController.pickPdfDocument`.



## 2026-12-15 — Subphase `v1.2-0.1.1` (Universal Local OCR, Searchable PDF & Batch Processing Engine Roadmap)

- [x] `[V1.2-1]` Completed read-only Rust & Flutter technical audit, authored line-cited root-cause report (`docs/audit/v1.2-universal-ocr-gap-analysis.md`), and established the `11`-subphase `v1.2` roadmap (`v1.2-0.1.1`..`v1.2-4.1.1`) across `ROADMAP.md` §16, `PROJECT_STATUS.md`, `TODO.md`, and `CHANGELOG.md`.
- [ ] `[V1.2-2]` Repair & harden `SearchablePdfGenerator` (`crates/docintel-pdf/src/searchable.rs`): collision-free font names (`/DocIntelOcrF1`, `/DocIntelOcrU*`), >254 unique Unicode glyph CMap + WinAnsi `0x80..=0x9F`, `/Rotate` + inherited `/MediaBox` coordinate transforms, and compressed streaming raster PDF assembly (`v1.2-1.1.1`).
- [ ] `[V1.2-3]` Enable `BMP` & multi-page TIFF decoding, `90°/180°/270°` coarse orientation detection, and photo-safe `OcrPreprocessConfig` in `crates/docintel-image` (`v1.2-1.2.1`).
- [ ] `[V1.2-4]` Wire `cls_session` 180° flip, width-bucketed mini-batching, process-wide `OcrEngineCache`, SQLite `SHA-256` content-hash OCR cache, and expanded language catalog + script detection (`v1.2-1.3.1`).
- [ ] `[V1.2-5]` Implement unified single-image, multi-image (individual & combined), and multi-page TIFF OCR -> Searchable PDF + `TXT`/`DOCX`/`JSON`/`CSV`/figures + `OutputValidator` in `docintel-core` & `docintel-ffi` (`v1.2-2.1.1`).
- [ ] `[V1.2-6]` Implement streaming cancellable/pausable single-page, selected-pages, and full-PDF OCR -> Searchable PDF with digital-vs-scanned detection and disk-backed intermediate page staging (`v1.2-2.2.1`).
- [ ] `[V1.2-7]` Implement persistent SQLite mixed-batch OCR queue (PDFs + images + folders), per-document failure isolation, dynamic worker parallelism (removing `doc_exec_mutex`), pause/resume/cancel/retry/remove, throughput/ETA telemetry, and crash recovery (`v1.2-2.3.1`).
- [ ] `[V1.2-8]` Add primary `OCR & Convert` navigation item (`Ctrl/Cmd+5`), `FilePickerService.pickFolder`, folder drag-and-drop, fix `AppSettingsStore` models-dir mismatch & `ModelsController` OCR status refresh, and build `OcrConvertScreen` (`v1.2-3.1.1`).
- [ ] `[V1.2-9]` Build dedicated Batch Processing Centre UI (`app/lib/features/ocr/`) keeping Scan Restoration Studio intact, with live speed/ETA/page telemetry and all queue lifecycle & export controls (`v1.2-3.2.1`).
- [ ] `[V1.2-10]` Enhance `DocumentViewerScreen` with OCR Selected Pages, Searchable PDF for images/non-Library PDFs/selected pages, View/Copy/Export Extracted Text, per-run language/DPI/preprocess options, and original-vs-OCR comparison (`v1.2-3.3.1`).
- [ ] `[V1.2-11]` Execute all 15 offline E2E acceptance tests, corpus CER/WER, large-PDF CPU/EP benchmarks, independent review, and `v1.2.0` manifest/SBOM alignment & sign-off (`v1.2-4.1.1`).


## 2026-12-15 — Subphase `v1.2-1.1.1`

- [x] `[V1.2-2]` Resolved in Subphase `v1.2-1.1.1` (completing Phase `v1.2-1.1`): hardened `crates/docintel-pdf/src/searchable.rs` with collision-free `/DocIntelOcrF1` & `/DocIntelOcrU*` font resources (cloning inherited `/Resources`), multi-plane `UnicodeType3Atlas` (>254 unique Unicode glyphs/page + WinAnsi `0x80..=0x9F`), `/Parent`-walked `/CropBox`/`/MediaBox`/`/Rotate` (`0°`/`90°`/`180°`/`270°`) text matrices, and streaming compressed `SearchablePdfWriter` (`FlateDecode` / `DCTDecode` JPEG); verified `217/217` Rust workspace tests (`27` runners, incl. `32/32` `docintel-pdf` PDFium round-trip tests), `cargo fmt`/`clippy -- -D warnings`/`deny --offline` ok, `generate_sbom.py --check-policy --check-notices` (`384` components, `0` violations), `5/5` matrix, `87/87` traceability, and `0` broken tracked `.md` links.

- [x] [V1.2-3] (2026-12-15) Completed Subphase `v1.2-1.2.1` (Universal Input Importer & Photo-Safe OCR Preprocessing): enabled `BMP` decode/encode/MIME (`Cargo.toml`, `crates/docintel-image`, `crates/docintel-ffi/src/api.rs`), implemented bounded multi-page TIFF frame counting & decoding via already-locked `tiff 0.11`, and added coarse `90°/180°/270°` orientation normalization plus photo-safe `preprocess_for_ocr` (`crates/docintel-image/src/ocr_preprocess.rs`) preserving embedded color photographs/diagrams even under Sauvola adaptive thresholding; verified `220/220` Rust tests across `27` runners, `clippy -- -D warnings`, `cargo deny --offline`, `generate_sbom.py` (`384` components, `0` violations), `5/5` matrix, `87/87` traceability, and `0` broken `.md` links.

- [x] [V1.2-4] (2026-12-15) Completed Subphase `v1.2-1.3.1` (Repair, Optimize & Cache OCR Inference Engine): wired `cls_session` 180° text-line angle classifier & width-bucketed mini-batch recognition in `crates/docintel-ocr/src/{ctc,engine}.rs`, added bounded LRU `OcrEngineCache` wired into `crates/docintel-ffi/src/ocr_bridge.rs`, added SQLite migration v2 `ocr_page_cache` (`SHA-256` lookup + LRU pruning) in `crates/docintel-storage`, and expanded offline language catalog to `29` languages + `Greek`/`Hebrew`/`Thai` & `detect_script_distribution`; verified `223/223` Rust tests across `27` runners, `clippy -- -D warnings`, `cargo deny --offline`, `generate_sbom.py` (`384` components, `0` violations), `5/5` matrix, `87/87` traceability, and `0` broken `.md` links.

- [x] [V1.2-5] (2026-12-15) Completed Subphase `v1.2-2.1.1` (Image & Multi-Page TIFF OCR Service + Multi-Format Exporters & `OutputValidator`): created `crates/docintel-core/src/output_validator.rs` (`validate_searchable_pdf_output`, `validate_companion_export_file`) and `crates/docintel-core/src/image_ocr.rs` (`run_image_ocr_service` supporting PNG/JPG/TIFF/BMP/WebP, streaming multi-page TIFFs, combined & individual searchable PDFs, photo-safe preprocessing, SQLite SHA-256 OCR cache, and TXT/DOCX/JSON/CSV/Markdown/extracted-figure exports); verified `225/225` Rust tests across `27` runners, `clippy -- -D warnings`, `cargo deny --offline`, `generate_sbom.py` (`384` components, `0` violations), `5/5` matrix, `87/87` traceability, and `0` broken `.md` links.

- [x] [V1.2-6] (2026-12-15) Completed Subphase `v1.2-2.2.1` (Streaming PDF OCR Service): created `crates/docintel-core/src/pdf_ocr.rs` (`run_pdf_ocr_service` supporting `FullDocument`, `SinglePage`, and `SelectedPages` modes with smart digital-vs-scanned detection, one-page-at-a-time streaming renders, SQLite `SHA-256` `ocr_page_cache` reuse, non-clobbering atomic searchable PDF output, companion TXT/DOCX/JSON/CSV/Markdown exports, and `OutputValidator` verification); verified `227/227` Rust tests across `27` runners, `clippy -- -D warnings`, `cargo deny --offline`, `generate_sbom.py` (`384` components, `0` violations), `5/5` matrix, `87/87` traceability, and `0` broken `.md` links.

- [x] [V1.2-7] (2026-12-15) Completed Subphase `v1.2-2.3.1` (Persistent Mixed-Batch Engine & FFI Exposure): added SQLite migration v3 `batch_ocr_tasks` (`crates/docintel-storage`), implemented `BatchOcrOrchestrator` (`crates/docintel-core/src/batch_ocr.rs`) with recursive folder/mixed PDF+image discovery, per-document error isolation, pause/cancel/retry & crash recovery, exposed 9 Universal OCR & Batch FFI endpoints in `crates/docintel-ffi/src/api.rs`, regenerated FRB v2 Dart bindings, and rebuilt `docintel_ffi.dll`; verified `228/228` Rust tests across `27` runners, `flutter analyze` (`0`), `flutter test --timeout 30s` (`104/104`), `clippy -- -D warnings`, `cargo deny --offline`, `generate_sbom.py` (`384` components, `0` violations), `5/5` matrix, `87/87` traceability, and `0` broken `.md` links.

- [x] [V1.2-8] (2026-12-15) Completed Subphase `v1.2-3.1.1` (`OCR & Convert` Primary Workspace): added `AppDestination.ocrConvert` (`OCR & Convert`, `/ocr-convert`, `Ctrl+5`), wired all 9 Universal OCR & Batch FFI wrappers in `DocIntelFfiService`, added `BMP` + `pickDirectory()` to `FilePickerService`, built `OcrConvertController` & `OcrConvertScreen` with all OCR modes, drag-and-drop/folder discovery, multi-format toggles, preprocessing/DPI/language controls, live engine readiness, extracted-text preview & Batch Centre handoff, plus `ocr_convert_screen_test.dart`; verified `flutter analyze` (`0`), `flutter test --timeout 30s` (`106/106`), `offline_network_isolation` (`2/2`), `5/5` matrix, `87/87` traceability, and `0` broken `.md` links.

- [x] [V1.2-9] (2026-12-15) Completed Subphase `v1.2-3.2.1` (Dedicated Batch Processing Centre UI): created `BatchOcrCentreController` & `BatchOcrCentrePanel` backed by persistent SQLite `batch_ocr_tasks` FFI, wired `SegmentedButton<BatchWorkspaceTab>` into `BatchScreen` and `OcrConvertScreen` handoff, surfaced full per-document metrics & controls (Add Files/Folder/Drop, Start All, Pause, Resume, Cancel, Retry Failed, Remove, Open Output Folder, Export Results), and added `batch_ocr_centre_test.dart`; verified `flutter analyze` (`0`), `flutter test --timeout 30s` (`107/107`), `offline_network_isolation` (`2/2`), `5/5` matrix, `87/87` traceability, and `0` broken `.md` links.

- [x] [V1.2-10] (2026-12-15) Completed Subphase `v1.2-3.3.1` (Enhanced Viewer OCR Controls): extended `DocumentViewerController.exportAsSearchablePdf` with `pageIndices` and single-image searchable PDF generation, upgraded `DocumentViewerScreen` toolbar OCR menu & right-pane Inspector/OCR drawer with `OCR Selected Pages...` (1-based range dialog) and `View Extracted Text` (Copy Text + Export TXT), and added widget test in `viewer_screen_test.dart`; verified `flutter analyze` (`0`), `flutter test --timeout 30s` (`108/108`), `offline_network_isolation` (`2/2`), `5/5` matrix, `87/87` traceability, and `0` broken `.md` links.

- [x] [V1.2-11] (2026-12-15) Completed Subphase `v1.2-4.1.1` (`v1.2.0` Universal OCR Acceptance, Independent Review & Release Sign-Off): created 15-point offline E2E acceptance suite `crates/docintel-core/tests/v1_2_universal_ocr_acceptance.rs` (`120`-page streaming PDF in `260.2 ms`, `31.8 MB` peak RSS, `119` SQLite cache hits), remediated Independent Reviewer findings (`H-1`, `M-1`, `M-2`, `L-1`, `L-3`), aligned all manifests/CI/SBOMs to `1.2.0`, updated `PERFORMANCE.md`, and verified `229/229` Rust across `28` runners, `flutter analyze` (`0`), `flutter test` (`108/108`), `generate_sbom.py` (`384` components, `0` violations), `verify_signing_workflow.py`, `5/5` matrix, `87/87` traceability, and `0` broken `.md` links.
- [ ] [POST-V1.2-L2] (2026-12-15) Low-priority follow-up from Independent `v1.2` Release Reviewer (`L-2`): route Viewer single-image searchable PDF export through `PdfViewerBackend` abstraction and clear `isRunningOcr` if user switches page mid-OCR.

## Subphase `v1.2.1-1.1.1` — Post-`v1.2.0` Independent-Review Polish Pass (2026-12-15)
- [x] `[POST-V1.2-L2]` Routed `DocumentViewerController.exportAsSearchablePdf` single-image export through `PdfViewerBackend.ocrImagesToSearchablePdf` (removing direct `ref.read(docIntelFfiProvider)` bypass) and cleared `isRunningOcr: false` in `runOcrCurrentPage` when switching pages mid-OCR.
- [x] `[V1.1-LOW-2]` Scoped Library `_DocumentPosterCard` `Indexed` / `OCR Pending` status pills per individual document (`doc.pageCount.clamp(1, widget.pendingOcrPages)`) instead of displaying the global workspace pending total on every card.
- [x] `[V1.1-LOW-3]` Tracked `_lastReconstructedPdfPath` when `exportReconstructedArtifact` exports `FfiReconstructFormat.reconstructedPdf` and preferred rasterizing that real PDF page in `_refreshSplitDiffAfterImage` (falling back cleanly to the synthesized Markdown/diff sheet if unavailable).
- [x] `[V1.1-LOW-4]` Routed unimported `SelectedDocumentFile` `Open Viewer` button through `LibraryController.importFilePath` when the local file exists (with fallback to direct `context.goNamed('viewer', extra: file)`) and surfaced PDF page-count pre-probe warnings in `BatchRestorationController.pickPdfDocument` via `statusMessage`.

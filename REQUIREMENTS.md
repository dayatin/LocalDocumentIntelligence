# Requirements & End-to-End Traceability Matrix (`REQUIREMENTS.md`)

**Canonical Source:** Promoted from [docs/audit/0.1.4-requirements-gap-analysis.md](docs/audit/0.1.4-requirements-gap-analysis.md) (87 traceable `REQ-*` IDs across 13 domains).  
**Traceability Chain:** `Requirement → Design → Implementation → Tests → Validation Evidence → Completion Status`  
**Status Values:** `NOT_STARTED` | `DESIGNED` | `IN_PROGRESS` | `VERIFIED` | `APPROVED`

---

## 1. Domain Summary & Rollup

| Domain | ID Range | Count | Current Stage 0 Status | Target Completion Stage |
|---|---|---:|---|---|
| Cross-Platform Targets | `REQ-PLAT-001`..`006` | 6 | `DESIGNED` (`0.2.1`) | Stage 1.4, 9.2 |
| Core Architecture | `REQ-ARCH-001`..`006` | 6 | `DESIGNED` (`0.2.2`, `0.2.3`) | Stage 1.1–1.6 |
| PDF & Document Engine | `REQ-PDF-001`..`007` | 7 | `DESIGNED` (`0.2.2`, `0.2.3`) | Stage 2.1–2.7 |
| Image Processing & Restoration | `REQ-IMG-001`..`008` | 8 | `DESIGNED` (`0.2.2`, `0.2.3`) | Stage 3.1–3.8 |
| OCR & Document Intelligence | `REQ-OCR-001`..`008` | 8 | `DESIGNED` (`0.2.2`, `0.2.3`) | Stage 4.1–4.8 |
| Document Reconstruction | `REQ-REC-001`..`007` | 7 | `DESIGNED` (`0.2.2`, `0.2.3`) | Stage 5.1–5.7 |
| Local AI & Model Management | `REQ-AI-001`..`008` | 8 | `DESIGNED` (`0.2.2`, `0.2.4`) | Stage 6.1–6.8 |
| Advanced User Experience | `REQ-UX-001`..`008` | 8 | `DESIGNED` (`0.2.3`) | Stage 7.1–7.8 |
| Privacy & Security | `REQ-SEC-001`..`008` | 8 | `DESIGNED` (`0.1.3`, `0.2.3`) | Stage 1, 6, 8 |
| Performance & Reliability | `REQ-PERF-001`..`006` | 6 | `DESIGNED` (`0.2.4`) | Stage 1, 6, 8 |
| Testing & Quality Gates | `REQ-QA-001`..`005` | 5 | `DESIGNED` (`TESTING.md`) | Stage 1–10 |
| GitHub Actions & Releases | `REQ-REL-001`..`006` | 6 | `DESIGNED` (`0.2.1`, `RELEASE.md`) | Stage 9.1–9.7 |
| Governance & Antigravity Env | `REQ-GOV-001`..`004` | 4 | **`VERIFIED` (`0.3.1`–`0.3.5`)** | Stage 0.3 |
| **TOTAL** | **13 Domains** | **87** | **4 `VERIFIED`, 83 `DESIGNED`** | **Stages 0–10** |

---

## 2. Stage 0 Completed Requirements Traceability (`REQ-GOV-001`..`004`)

| Req ID | Requirement Summary | Design | Implementation | Tests / Validation | Evidence | Status |
|---|---|---|---|---|---|---|
| `REQ-GOV-001` | 20 core governance/engineering documents (incl. append-only `TODO.md`/`CHANGELOG.md`) | `ROADMAP.md` (`0.3.5`) | All 20 root docs created | Automated 20-doc presence & non-empty check | `0.3.5` report (`2284d86`) | `APPROVED` |
| `REQ-GOV-002` | 14 specialized agent roles & 12 reusable project skills | `AGENT_GUIDE.md` | `AGENT_GUIDE.md` + 12 `.agents/skills/*/SKILL.md` | Automated schema + 7-section validator (`12/12` pass, `14` roles) | `0.3.2` report | `APPROVED` |
| `REQ-GOV-003` | Antigravity rules (`AGENTS.md`, `GEMINI.md`, `.agents/rules/`) & 6 workflows | `agy-customizations` docs | `AGENTS.md`, `GEMINI.md`, 3 `.agents/rules/*.md`, 6 `workflow-*` skills | Automated byte-limit & frontmatter validator (`3/3` rules, `6/6` workflows) | `0.3.1` & `0.3.3` reports | `APPROVED` |
| `REQ-GOV-004` | GitHub repo init, PR/issue templates, branch protection & subphase gate | `0.3.4` plan | `.git` (`main`), `.gitignore`, `.gitattributes`, `.github/*` | `git init`/`commit` `634f7b9`, clean `git status` | `0.3.4` report | `APPROVED` |
| `REQ-ARCH-002` | Shared modular Rust processing core (workspace crates) | `ARCHITECTURE.md` (`0.2.3`) | `Cargo.toml`, `crates/docintel-*` (types, storage, core, ffi complete) | `cargo fmt/clippy/test/deny` (37/37 pass in `1.6.1`, 40/40 pass in `2.1.1`) | `1.1.1` + `1.3.1` + `1.6.1` reports (`738f6ce`, Stage 1 foundation approved) | `APPROVED` |
| `REQ-ARCH-005` | Structured redacted logging, explicit error taxonomy & cancellable task manager | `ARCHITECTURE.md` (`0.2.3`) | `docintel-types::error`, `docintel-core/src/{logging,scheduler}.rs` | `cargo test -p docintel-core` (5/5 pass: redaction, concurrency cap, cancel & resume) | `1.6.1` report (`738f6ce`, Phase 1.6 approved) | `APPROVED` |
| `REQ-PDF-001` | High-fidelity PDF parsing, open/count/metadata, tiled rendering & RGBA output via PDFium (`ADR-003`) | `ARCHITECTURE.md` (`0.2.3`), `native_deps.lock.json` | `crates/docintel-pdf/src/{engine,tile_cache,tiled_renderer,lib}.rs`, `native_deps.lock.json` (`chromium/8206`) | `cargo test -p docintel-pdf` (`10/10` pass incl. stitched tile fidelity, cache hits, cancel & `corpus_smoke`) | `2.1.1` (`352405d`) + `2.1.2` (`4df5285`, Phase 2.1 approved) | `APPROVED` |
| `REQ-PDF-002` | Document navigation UI, lazy page thumbnails, outline/bookmark tree & progressive zoom/pan viewer | `ARCHITECTURE.md` (`0.2.3`), `2.2.1` | `crates/docintel-ffi/src/api.rs`, `app/lib/features/viewer/*`, `app_router.dart`, `library_screen.dart` | `cargo test -p docintel-ffi` (`7/7` pass), `flutter test` (`30/30` pass incl. live FFI viewer + desktop/mobile UI) | `2.2.1` report (`61d07db`, Phase 2.2 approved) | `APPROVED` |
| `REQ-PDF-003` | Read, update & privacy-strip PDF `/Info` + XMP metadata atomically across `lopdf` and PDFium | `ARCHITECTURE.md` (`0.2.3`), `PRIVACY.md` | `crates/docintel-pdf/src/{metadata,engine}.rs`, `crates/docintel-ffi/src/api.rs` | `cargo test -p docintel-pdf -p docintel-ffi` (`metadata_*` & `pdf_metadata_ffi_*` pass) | `2.3.1` report (`5a636bd`, Phase 2.3 approved) | `APPROVED` |
| `REQ-PDF-004` | Page extraction, multi-doc merge, range/chunk split, permutation reorder, delete & 90-deg rotation (`lopdf`) | `ARCHITECTURE.md` (`0.2.3`) | `crates/docintel-pdf/src/{page_ops,limits_guard,lib}.rs` | `cargo test -p docintel-pdf` (`page_ops::*`: pixel parity, page count/order, rotation dims, negative guards pass) | `2.4.1` report (`35dd1c6`, Phase 2.4 approved) | `APPROVED` |
| `REQ-PDF-005` | Embedded PDF text & raster image extraction with normalized `0.0..=1.0` page coordinates and limit guards | `ARCHITECTURE.md` (`0.2.3`) | `crates/docintel-pdf/src/{extract,engine,corpus,lib}.rs` | `cargo test -p docintel-pdf` (`extract::*`: ground-truth text/font/bbox & `16x8` raster IoU `> 0.98`, dim guard pass) | `2.5.1` report (`d8d8456`, Phase 2.5 approved) | `APPROVED` |
| `REQ-PDF-006` | PDF annotations (Highlight, Note, Ink, SquareBox) persistence, deletion & reload across `lopdf`, PDFium, FFI & Flutter UI | `ARCHITECTURE.md` (`0.2.3`) | `crates/docintel-pdf/src/annotations.rs`, `crates/docintel-ffi/src/api.rs`, `app/lib/features/viewer/*` | `cargo test -p docintel-pdf -p docintel-ffi` (`annotations::*` & `pdf_annotations_ffi_*`), `flutter test` (`ffi_bridge_test.dart` pixel-diff + `viewer_screen_test.dart`) | `2.6.1` report (`08a3138`, Phase 2.6 approved) | `APPROVED` |
| `REQ-PDF-007` | Export and format conversion (`PDF/A-friendly PDF`, `PNG`/`JPEG`/`TIFF`, `TXT`/`MD`/`JSON`) with decoder & schema validation | `ARCHITECTURE.md` (`0.2.3`) | `crates/docintel-pdf/src/{export,limits_guard,lib}.rs`, `crates/docintel-ffi/src/api.rs`, `app/lib/features/viewer/*` | `cargo test -p docintel-pdf -p docintel-ffi` (`export::*` & `pdf_export_ffi_*`), `flutter test` (`ffi_bridge_test.dart` & `viewer_screen_test.dart` export dialog) | `2.7.1` report (Phase 2.7 & Stage 2 complete) | `VERIFIED` |
| `REQ-UX-002` | Interactive desktop/mobile adaptive document workspace & keyboard navigation | `ARCHITECTURE.md` (`0.2.2`, `0.2.3`) | `app/lib/features/viewer/document_viewer_screen.dart`, `library_screen.dart` | `flutter test` (`viewer_screen_test.dart`: desktop `1280x800` & mobile `390x844` zero overflow) | `2.2.1` report (viewer active; inspector/compare UX in Stage 7) | `IN_PROGRESS` |
| `REQ-PERF-002` | Bounded tile/bitmap cache (`<= 96/256/512 MB`) & Tier A/B/C render latency budgets | `0.2.4` budgets | `crates/docintel-pdf/src/{tile_cache,tiled_renderer}.rs` | `cargo test -p docintel-pdf` (`16.91ms` @ 150 DPI, `48.16ms` @ 300 DPI, `34.78MB` resident) | `2.1.2` report (tiled PDF budgets met; UI/OCR profiling in Stages 4 & 8) | `IN_PROGRESS` |
| `REQ-SEC-007` | Anti-DoS malicious PDF & resource-limit validation before C++ PDFium execution | `SECURITY.md` (`0.1.3`), `0.2.4` | `crates/docintel-pdf/src/limits_guard.rs`, `tests/corpus/malicious/*` | `cargo test -p docintel-pdf` (`rejects_empty_garbage_oversized_and_deeply_nested_pdfs` + `corpus_smoke`) | `2.1.1` report (PDF pre-flight guards active; archive/image guards in Stage 3) | `IN_PROGRESS` |
| `REQ-QA-003` | Representative multi-category test corpus (clean + malicious fixtures) | `TESTING.md` (`10`) | `tests/corpus/README.md`, `tests/corpus/{clean,malicious}/*`, `crates/docintel-pdf/tests/corpus_smoke.rs` | `cargo test -p docintel-pdf --test corpus_smoke` (`1/1` pass) | `2.1.1` report (clean & malicious fixtures active; remaining categories in Stages 2–5) | `IN_PROGRESS` |
| `REQ-SEC-004` | Zero document-content telemetry or unredacted crash logs | `SECURITY.md` (`0.1.3`) | `docintel-types::DocIntelError`, `docintel-core/src/logging.rs` | `cargo test -p docintel-core` (`redacted_wrappers_and_tracing_subscriber_strip_sensitive_content`) | `1.6.1` report (runtime logging verified; final audit in `8.5.1`) | `IN_PROGRESS` |
| `REQ-PERF-001` | Bounded concurrency & memory-aware task scheduling | `0.2.4` budgets | `docintel-types::DeviceTier`, `docintel-core/src/scheduler.rs` | `cargo test -p docintel-core` (Tier A/B/C/thermal caps & peak concurrency verified) | `1.6.1` report (scheduler active; stress tests in `8.4.1`) | `IN_PROGRESS` |
| `REQ-ARCH-003` | Safe Dart ↔ Rust FFI bridge with panic isolation & zero-copy buffers | `ARCHITECTURE.md` (`0.2.2`, `0.2.3`) | `flutter_rust_bridge.yaml`, `crates/docintel-ffi/src/{guard,api}.rs`, `app/lib/core/ffi/*` | `cargo test` (6/6 FFI + panic guard pass), `flutter test` (5/5 live DLL FFI tests pass) | `1.3.2` report (`dd8be0f`, Phase 1.3 complete) | `APPROVED` |
| `REQ-PLAT-001` | Support Android (arm64-v8a; optional armeabi-v7a/x86_64) | `0.2.1` feasibility | `app/android/app/{build.gradle.kts,src/main/AndroidManifest.xml}` | `flutter test` (`platform_mobile_test.dart`: minSdk 28+, ABIs, `jniLibs`, zero `INTERNET`) | `1.4.2` report (config complete; APK/AAB CI build in `9.2.1`) | `IN_PROGRESS` |
| `REQ-PLAT-002` | Support iOS / iPadOS (arm64) | `0.2.1` feasibility | `app/ios/Runner/Info.plist`, `app/ios/Flutter/{Debug,Release}.xcconfig` | `flutter test` (`platform_mobile_test.dart`: iOS 15.0+, sandbox, BGTask, export compliance) | `1.4.2` report (config complete; Xcode CI build in `9.2.1`) | `IN_PROGRESS` |
| `REQ-PLAT-003` | Support Windows (x86_64) | `0.2.1` feasibility | `app/windows/CMakeLists.txt` (`docintel_ffi.dll` bundle hook) | `flutter analyze/test` (desktop tests pass; MSVC build in CI / post-`[ENV-002]`) | `1.4.1` report (`a07305e`, config complete; CI build in `9.2.1`) | `IN_PROGRESS` |
| `REQ-PLAT-004` | Support Linux (x86_64) | `0.2.1` feasibility | `app/linux/CMakeLists.txt` (`$ORIGIN/lib` + `libdocintel_ffi.so` bundle hook) | `flutter analyze/test` (desktop tests pass; Linux build in CI) | `1.4.1` report (`a07305e`, config complete; CI build in `9.2.1`) | `IN_PROGRESS` |
| `REQ-PLAT-005` | Support macOS (arm64 & x86_64 / universal) | `0.2.1` feasibility | `app/macos/Runner/*.entitlements` (App Sandbox + user-selected rw + bookmarks) | `flutter analyze/test` (desktop tests pass; macOS build in CI) | `1.4.1` report (`a07305e`, config complete; CI build in `9.2.1`) | `IN_PROGRESS` |
| `REQ-PLAT-006` | Native OS integrations (scoped file pickers, app-private dirs) | `0.2.1` feasibility | `app/lib/core/platform/{app_paths,file_picker_service,mobile_platform_config}.dart` | `flutter test` (`platform_desktop_test.dart` + `platform_mobile_test.dart` pass) | `1.4.1` + `1.4.2` reports (`a14bc46`, Phase 1.4 complete) | `APPROVED` |
| `REQ-ARCH-004` | Local SQLite metadata/index DB + filesystem storage + optional SQLCipher encryption | `ARCHITECTURE.md` (`0.2.2`, `0.2.3`, `ADR-010`) | `crates/docintel-storage/src/{migrations,db,blob_store,temp,encryption}.rs` | `cargo test -p docintel-storage` (8/8 pass: migrations, FTS5, AES-256-GCM vault, wrong-key reject, rekey) | `1.5.1` + `1.5.2` reports (`bf8569b`, Phase 1.5 complete) | `APPROVED` |
| `REQ-SEC-006` | App-private storage, optional SQLCipher DB encryption & RAII temp cleanup | `SECURITY.md` (`0.1.3`, `ADR-010`) | `crates/docintel-storage/src/{blob_store,temp,encryption}.rs` + `app_paths.dart` | `cargo test -p docintel-storage` (8/8 pass) + `platform_desktop_test.dart` | `1.4.1` + `1.5.1` + `1.5.2` reports (`bf8569b`, Phase 1.5 complete) | `APPROVED` |
| `REQ-SEC-001` | Zero document-data egress; processing crates have zero network deps | `SECURITY.md` (`0.1.3`, `0.2.3`) | `deny.toml` + 10 offline crates (`docintel-models` isolated) | `cargo deny check` (`advisories/bans/licenses/sources ok`) | `1.1.1` + `1.3.1` reports (compile-time ban active; offline E2E in `8.6.1`) | `IN_PROGRESS` |
| `REQ-ARCH-001` | Flutter / Dart adaptive UI shell and design system | `ARCHITECTURE.md` (`0.2.2`, `0.2.3`) | `app/lib/core/{theme,layout,navigation,settings}`, `app/lib/features/*` | `flutter analyze` (0 issues), `flutter test` (14/14 pass) | `1.2.1` + `1.2.2` reports (`1ca124a`, Phase 1.2 complete) | `APPROVED` |

---

## 3. Stage 1–10 Requirements Registry (`REQ-PLAT`..`REQ-REL`)

Full per-requirement specifications for all 83 Stage 1–10 `REQ-*` IDs are maintained in [docs/audit/0.1.4-requirements-gap-analysis.md](docs/audit/0.1.4-requirements-gap-analysis.md) and mapped to exact subphases in [ROADMAP.md](ROADMAP.md). As each Stage 1–10 subphase is implemented and verified, its `REQ-*` rows will be promoted into Section 2 above with concrete crate/file paths, test commands, coverage metrics, and commit SHAs.

# Testing & Quality Assurance Strategy (`TESTING.md`)

**Requirements Covered:** `REQ-QA-001`..`005`, `REQ-SEC-008`, `REQ-PERF-005`

## 1. Required Validation Categories

1. **Unit Tests:** Pure logic in `docintel-types`, `docintel-image`, `docintel-pdf`, `docintel-ocr`, `docintel-reconstruct`, `docintel-storage`, `docintel-core`, `docintel-models`, and Dart Riverpod controllers.
2. **Integration Tests:** End-to-end Rust pipeline flows, SQLite/FTS5/SQLCipher migrations, and Dart ↔ Rust `docintel-ffi` calls/streams.
3. **End-to-End (E2E) & Widget Tests:** Real Flutter user workflows (import → render → restore → OCR → reconstruct → export) with zero inert controls.
4. **Regression Tests:** Full workspace test execution before every subphase completion.
5. **Performance & Memory Tests:** `criterion` benchmarks (`docintel-bench`) and Tier A/B/C RSS validation (`PERFORMANCE.md`).
6. **Security & Offline Isolation Tests:** `cargo-deny`, malicious corpus tests, tamper-rejection tests, Linux `unshare -n` (`scripts/verify_offline_isolation.sh`), and Windows PID socket audit (`scripts/verify_offline_isolation.ps1`) zero-egress E2E tests.

## 2. Coverage & Semantic Assertion Policy

- **Critical Processing & Business Logic:** Target **>= 95% meaningful test coverage** enforced on CI via `scripts/check_coverage_gate.py` (`cargo llvm-cov --workspace` / `flutter test --coverage`). Local regression baseline: `190` Rust tests across `27` suites (`cargo test --workspace`) + `65` Flutter tests (`flutter test --timeout 30s`).
- **Semantic Output Validation:** Tests must assert real outputs (exact page count, page order, CER/WER bounds, bounding-box alignment, schema-valid OOXML/PDF reopening, round-trip metadata/annotations), never merely `Result::is_ok()` or exit code `0`.

## 3. 10-Category Representative Test Document Corpus (`tests/corpus/` — See [tests/corpus/README.md](tests/corpus/README.md))

| # | Category | Validation Focus |
|---|---|---|
| 1 | Clean digital PDFs | Exact rendering, embedded text/image extraction, metadata round-trip |
| 2 | Low-quality / noisy / shadowed scans | Image restoration PSNR/SSIM & >=15% OCR CER improvement |
| 3 | Rotated & skewed pages | Auto-crop IoU >=0.90, residual deskew <0.5° |
| 4 | Multilingual documents | Offline language packs, Unicode/RTL/CJK preservation |
| 5 | Tables & mathematical expressions | Cell structure accuracy & LaTeX formula extraction |
| 6 | Complex mixed layouts | Header/footer, figures, captions, provenance tagging |
| 7 | Multi-column pages | Correct reading-order reconstruction |
| 8 | Images & diagrams | High-fidelity asset cropping & DOCX/PDF embedding |
| 9 | Large documents (100+ pages) | Streaming memory cap (Tier A <=450 MB RSS) & cancellation |
| 10 | Corrupted & malicious inputs | Safe `DocIntelError` rejection of bombs, cyclic PDFs & path traversal |

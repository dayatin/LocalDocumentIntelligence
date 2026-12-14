# Privacy & Local-Only Processing Guarantees (`PRIVACY.md`)

## 1. Core Privacy Commitment

This platform is architected from the ground up as a **100% local-first, zero-egress document intelligence system**:

1. **Zero Document-Data Egress:** Your PDFs, scanned images, OCR text, reconstructed DOCX/PDF files, thumbnails, annotations, filenames, and document metadata **never leave your device**.
2. **100% Local OCR & AI Inference:** All PDF rendering, image restoration, OCR, layout/table/math recognition, document reconstruction, summarization, and classification run locally on your device's CPU/GPU/NPU via ONNX Runtime and native Rust. There is **no cloud fallback**.
3. **No Mandatory Account or Telemetry:** No cloud login, sign-up, or document-content analytics exist.
4. **Isolated Opt-In Networking:** Internet connectivity is used **exclusively** for explicit, user-initiated actions inside the isolated `docintel-models` crate (downloading signed AI models, OCR language packs, or checking for app updates). Users can enable **Offline Lock** in Settings to disable even optional downloads and import all models from local files.
5. **Compile-Time & Runtime Verification:**
   - Compile-time: `cargo-deny` forbids HTTP/socket crates in every processing, storage, orchestration, and FFI crate.
   - Runtime: Automated offline network-isolation tests (`unshare -n` via `scripts/verify_offline_isolation.sh` and Win32 PID socket audit via `scripts/verify_offline_isolation.ps1`) prove end-to-end document workflows succeed with zero outbound network sockets.
6. **Local Hygiene:** Working files stay inside OS app-private sandboxed directories, temporary files are cleaned up automatically via RAII, AES-256-GCM `SealedDatabaseSession` (`ADR-010`, plus optional SQLCipher hooks) protects the local SQLite database, and diagnostic logs redact document text and user file paths.

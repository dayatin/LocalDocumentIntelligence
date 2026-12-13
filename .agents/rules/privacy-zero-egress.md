---
description: Contextual rule enforcing zero document-data egress, compile-time network isolation, and local data hygiene.
---

# Privacy & Zero-Egress Rule

1. **Zero Network Crates in Offline Core:** Never add HTTP, socket, telemetry, or analytics dependencies to `docintel-types`, `docintel-storage`, `docintel-pdf`, `docintel-image`, `docintel-ai`, `docintel-ocr`, `docintel-reconstruct`, `docintel-core`, or `docintel-ffi`.
2. **Model Updater Isolation:** `docintel-models` may only fetch user-initiated signed model manifests, weights, language packs, and app updates over HTTPS. Never pass document IDs, filenames, page buffers, or OCR text into `docintel-models`.
3. **Log & Error Redaction:** Never log raw document text, user file paths, metadata titles, or extracted PII in `tracing` events or `DocIntelError` messages.
4. **Temp File Hygiene:** Always create temporary files inside OS app-private temp directories using RAII guards that delete files on drop, error, or cancellation.
5. **Cryptographic Model Verification:** Never load an ONNX model or language pack unless its Ed25519 signature and SHA-256 digest have been verified against the signed manifest.

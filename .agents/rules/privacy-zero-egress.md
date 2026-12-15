---
trigger: always_on
description: Always-on zero document-data egress, compile-time network isolation, and local data hygiene contract.
---

# Privacy & Zero-Egress Rule

1. **Zero Network Crates in Offline Core:** Never add HTTP, socket, TLS, telemetry, or analytics dependencies to `docintel-types`, `docintel-storage`, `docintel-pdf`, `docintel-image`, `docintel-ai`, `docintel-ocr`, `docintel-reconstruct`, `docintel-core`, `docintel-ffi`, or `docintel-bench` (`cargo deny --offline` must pass).
2. **Isolated Model Updater:** `docintel-models` is the sole crate permitted opt-in HTTPS fetches (gated by Settings `Offline Lock`), and must never receive document IDs, filenames, page buffers, or OCR text.
3. **Cryptographic Model Integrity:** Verify **Ed25519 signature + SHA-256 digest** before staging or activating any downloaded/imported model or language pack.
4. **Log & Error Redaction:** Never emit raw document text, user file paths, metadata titles, or PII in `tracing` events or `DocIntelError` messages.
5. **App-Private RAII Hygiene:** Store temporary files in OS app-private temp directories using RAII guards that clean up on drop, error, or cancellation.

---
description: Contextual rule enforcing Rust memory safety, panic-safe FFI boundaries, ResourceLimits, and cooperative cancellation.
---

# Rust Safety & FFI Boundary Rule

1. **No Panics on Untrusted Data:** Never call `.unwrap()`, `.expect()`, or unchecked slice indexing on untrusted PDF, image, archive, OCR, or FFI inputs. Return typed `DocIntelError`.
2. **FFI Panic Guard:** Every `docintel-ffi` entry point and C/C++ binding wrapper (PDFium, ONNX Runtime, optional OpenCV) MUST catch panics (`std::panic::catch_unwind`) and keep `unsafe` blocks minimal and documented with `// SAFETY:` comments.
3. **ResourceLimits First:** Validate dimensions, pixel count, archive ratio/bytes, and PDF nesting depth against `ResourceLimits` **before** allocating decode buffers.
4. **Cooperative Cancellation:** Check `cancel.is_cancelled()` between every page, tile, and inference step so cancellation completes within Tier A/B/C latency budgets (<= 150 ms).
5. **License Hygiene:** Never add `GPL`, `AGPL`, `SSPL`, `CC-BY-NC`, or unlicensed crates; run `cargo deny check` whenever `Cargo.toml` or `Cargo.lock` changes.

---
trigger: glob
glob: "crates/**/*.rs"
description: Rust memory safety, panic-free workspace lints, catch_unwind FFI boundary, ResourceLimits, and cooperative cancellation.
---

# Rust Safety & FFI Boundary Rule

1. **Zero Panic Policy:** Obey `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]` across all workspace crates. Return typed `DocIntelError`; never use `.unwrap()`, `.expect()`, or unchecked slice indexing on untrusted inputs.
2. **FFI Panic Isolation:** Wrap every `docintel-ffi` entry point and C/C++ wrapper (PDFium, ONNX Runtime) with `std::panic::catch_unwind`. Keep `unsafe` blocks minimal and annotated with `// SAFETY:` comments.
3. **Pre-Decode ResourceLimits:** Validate image dimensions, pixel count, PDF nesting/size caps, archive ratios, and relative paths via `ResourceLimits` **before** allocating decode buffers.
4. **Cooperative Cancellation & Streaming:** Check `CancelToken::is_cancelled()` between every page, tile, and inference step; stream large PDFs one page bitmap at a time rather than loading full documents into RAM.
5. **License Gate:** Reject `GPL`, `AGPL`, `SSPL`, `CC-BY-NC`, and unlicensed crates; re-run `cargo deny --offline check` after any `Cargo.toml` or `Cargo.lock` change.

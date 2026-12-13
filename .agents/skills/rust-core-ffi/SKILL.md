---
name: rust-core-ffi
description: >-
  Use this skill when designing, implementing, or reviewing Rust workspace crates
  (crates/docintel-*), trait contracts, concurrency/cancellation, or Dart-Rust
  FFI bindings via flutter_rust_bridge v2.
---

# Rust Architecture and Safe FFI

## Purpose
Maintain a memory-safe, zero-egress, modular Rust core (`crates/docintel-*`) and panic-safe `flutter_rust_bridge` v2 FFI layer (`ADR-002`).

## Invocation Conditions
- Creating or modifying Rust crates, Cargo workspace manifests, shared traits, error types, or `docintel-ffi` bindings.
- Updating `flutter_rust_bridge` generated code or async job streams.

## Instructions
1. Enforce the crate dependency DAG (`docs/architecture/0.2.3-architecture-and-interfaces.md`); never introduce circular dependencies.
2. Keep **zero network dependencies** in all crates except `docintel-models`.
3. Accept `&ResourceLimits` and `&CancelToken` on all long-running or untrusted-input operations; check cancellation cooperatively between pages/tiles.
4. Return typed `DocIntelError` with document text and user paths redacted from `Display`/`tracing` output.
5. Isolate any C/C++ FFI calls behind minimal audited `unsafe` modules with `std::panic::catch_unwind` at every FFI boundary.
6. Use zero-copy `Vec<u8>` / `Uint8List` transfers across `docintel-ffi` and emit progress via `StreamSink<JobEvent>`.
7. Run `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace`.

## Tools
- `cargo`, `rustc`, `rustfmt`, `clippy`, `cargo-deny`, `flutter_rust_bridge_codegen`.

## Constraints
- Never `unwrap()`/`expect()` on untrusted user input or FFI boundaries.
- Never add network crates (`reqwest`, `hyper`, `ureq`, etc.) outside `docintel-models`.
- Target `>= 95%` meaningful test coverage on critical logic.

## Expected Outputs
- Clean, clippy-warning-free Rust code and synchronized FRB Dart/Rust bindings.
- Comprehensive unit and FFI integration tests.

## Validation Checklist
- [ ] `cargo fmt --check` passes.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes.
- [ ] `cargo test --workspace` passes with semantic assertions.
- [ ] `cargo deny check` passes (no banned licenses or network deps in offline crates).

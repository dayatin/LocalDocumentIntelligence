---
name: local-ai-models
description: >-
  Use this skill when working on ONNX Runtime integration (crates/docintel-ai),
  hardware capability probing, CoreML/XNNPACK/DirectML execution providers,
  adaptive model tiers, or signed model downloads/offline imports
  (crates/docintel-models).
---

# Local AI Inference and Model Management

## Purpose
Run all AI inference locally via ONNX Runtime (`ort`) with dynamic hardware acceleration + CPU fallback (`ADR-006`) and manage models securely with Ed25519 + SHA-256 verification (`docintel-models`).

## Invocation Conditions
- Modifying `crates/docintel-ai` or `crates/docintel-models`.
- Adding execution provider routing, adaptive `tiny`/`standard`/`accurate` model selection, offline model import, or local summarization/classification/extraction models.

## Instructions
1. Probe hardware at startup (RAM, CPU SIMD, GPU/NPU EP availability) and classify device into Tier A, B, or C (`0.2.4`).
2. Route execution providers dynamically (CoreML on Apple, XNNPACK on Android, DirectML on Windows, CPU everywhere); if an EP fails init or benchmarks slower than CPU on warmup, auto-disable it and fall back deterministically to CPU.
3. Enforce ONNX session residency limits (max 1 heavy session on Tier A; idle eviction on Tier B/C).
4. In `docintel-models`, verify **Ed25519 manifest signature + SHA-256 file digest** in a staging directory BEFORE atomic promotion to active registry; roll back on any failure.
5. Support 100% offline local file import for every model and language pack; block all HTTPS downloads when user enables Offline Lock.

## Tools
- `cargo test -p docintel-ai -p docintel-models`, pinned ONNX Runtime binaries (`native_deps.lock.json`).

## Constraints
- `docintel-ai` MUST have **zero network dependencies**.
- `docintel-models` MUST NEVER accept document content, filenames, or OCR text.
- Reject models with `CC-BY-NC`, `GPL`/`AGPL`, or missing license metadata.

## Expected Outputs
- Verified `docintel-ai` runtime with EP fallback tests and `docintel-models` tamper-rejection / rollback tests.

## Validation Checklist
- [ ] EP failure/mismatch falls back cleanly to deterministic CPU inference.
- [ ] Tampered hash or invalid Ed25519 signature is rejected and rolled back cleanly.
- [ ] Offline local model import passes with zero network access.
- [ ] Model license metadata validated against Tier 1–3 policy.

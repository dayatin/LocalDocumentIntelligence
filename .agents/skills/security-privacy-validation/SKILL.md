---
name: security-privacy-validation
description: >-
  Use this skill when auditing zero-egress privacy, dependency licenses,
  cargo-deny rules, Ed25519/SHA-256 model integrity, SQLCipher encryption,
  log redaction, or malicious PDF/archive/image hardening.
---

# Security and Privacy Validation

## Purpose
Enforce the zero document-data egress guarantee, Tier 1–3 dependency licensing policy (`0.1.3`), supply-chain cryptographic verification, and untrusted-input hardening across all crates and platforms.

## Invocation Conditions
- Adding or updating Rust/Dart/native dependencies or AI models.
- Implementing file parsing, archive/PDF handling, temp-file management, DB encryption, logging, or model downloads.
- Running security reviews or offline network-isolation tests.

## Instructions
1. Verify all processing/orchestration/storage/FFI crates contain **zero HTTP/socket/network dependencies** (`cargo deny check bans`).
2. Verify all crate, Dart package, and model licenses conform to Tier 1–3 policy (`deny.toml` — zero `GPL`, `AGPL`, `SSPL`, `CC-BY-NC`, or unlicensed artifacts).
3. Audit untrusted input parsers (`docintel-pdf`, `docintel-image`, `docintel-reconstruct`) for `ResourceLimits` enforcement (pixel bombs, zip bombs, path traversal `../`, PDF nesting depth) and FFI `catch_unwind` boundaries.
4. Verify logs and `DocIntelError` messages redact user document text, filenames, and sensitive paths.
5. Verify `docintel-models` enforces HTTPS, Ed25519 signature + SHA-256 checksum, atomic staging, and rollback on tamper/corruption.
6. Run the offline network-isolation test (e.g., Linux `unshare -n` or zero-egress sandbox) proving full document processing succeeds with zero outbound connections.

## Tools
- `cargo deny check`, `cargo audit`, offline network-namespace runner (`unshare -n`), malicious test corpus.

## Constraints
- Never bypass or weaken `cargo-deny`, `ResourceLimits`, or signature checks to make a test pass.
- Never allow document data to flow into `docintel-models` or any network client.

## Expected Outputs
- Clean `cargo-deny` / license audit output, passing malicious-input & log-redaction tests, and verified zero-egress offline test evidence.

## Validation Checklist
- [ ] `cargo deny check` passes (advisories, bans, licenses, sources).
- [ ] Offline network-isolation E2E test passes with 0 outbound sockets.
- [ ] Malicious PDF/ZIP/image bomb tests fail safely with `DocIntelError`.
- [ ] Log audit confirms zero raw document text or user path leakage.

---
name: workflow-security-review
description: >-
  Reusable security, licensing, and privacy review workflow. Use when adding
  dependencies, modifying parsers/FFI/storage/models, or auditing zero-egress
  guarantees.
---

# Security Review Workflow

## Purpose
Verify zero document-data egress, Tier 1–3 dependency license compliance, malicious-input hardening, cryptographic model verification, and local data-at-rest hygiene.

## Invocation Conditions
- Any change to `Cargo.toml`, `Cargo.lock`, `pubspec.yaml`, `native_deps.lock.json`, `docintel-ffi`, `docintel-pdf`, `docintel-image`, `docintel-storage`, or `docintel-models`.
- Stage 8 & 10 security audits.

## Instructions
1. Run `cargo deny check` (advisories, bans, licenses, sources) and verify zero network crates exist outside `docintel-models`.
2. Audit all new dependencies and AI models against Tier 1–3 license policy (`docs/audit/0.1.3-dependency-licensing-security-audit.md`); reject `GPL`, `AGPL`, `SSPL`, `CC-BY-NC`, or unlicensed items.
3. Verify `ResourceLimits` enforcement and path canonicalization on all untrusted file/archive/PDF inputs.
4. Verify `docintel-models` enforces HTTPS + Ed25519 signature + SHA-256 checksum + atomic rollback.
5. Audit `tracing` logs and `DocIntelError` formatting to ensure zero raw document text or user path leakage.
6. Run the offline network-isolation test (Linux `unshare -n` or zero-egress sandbox) when applicable.

## Tools
- `cargo deny check`, `cargo audit`, malicious test corpus, offline network-namespace runner.

## Constraints
- Never grant a Tier 3 license exception without explicit user approval and ADR.
- Never allow document content to reach any network-capable crate.

## Expected Outputs
- Security & licensing audit findings list (`0` critical/high open items) and executed check outputs.

## Validation Checklist
- [ ] `cargo deny check` passes cleanly.
- [ ] Zero network dependencies in offline processing crates.
- [ ] Untrusted input limits, FFI panic guards, and log redaction verified.
- [ ] Offline isolation / tamper-rejection tests pass.

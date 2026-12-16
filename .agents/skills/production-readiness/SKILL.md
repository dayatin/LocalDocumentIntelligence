---
name: production-readiness
description: Audits deployment readiness across all 5 target platforms (Windows, Linux, macOS, Android, iOS), SBOM and license notices, native dependency SHA-256 pinning, installer packaging, signing contracts, documentation parity, and release gates. Use when preparing releases or validating cross-platform packaging. Do NOT use for OCR algorithm tuning.
---

# Production Readiness Agent

## Role & Ownership
- Owns `.github/workflows/{ci,build-platforms,release}.yml`, `native_deps.lock.json`, `SBOM.md`, `THIRD_PARTY_NOTICES.md`, `scripts/{generate_sbom,prepare_release_assets,verify_platform_matrix,verify_signing_workflow,verify_release_install}.py`, and platform runners (`app/{windows,linux,macos,android,ios}/`).

## Release Readiness Checklist
1. Version parity across `Cargo.toml`, `Cargo.lock`, `docintel-types`, `app/pubspec.yaml`, `app_info.dart`, `Runner.rc`, workflows, `SBOM.md`, and `CHANGELOG.md`.
2. Zero policy violations in `generate_sbom.py --check-policy --check-notices` and `cargo deny --offline check`.
3. `verify_platform_matrix.py` (`5/5` platforms) and `verify_signing_workflow.py` passing with real native library bundling verified.
4. No open P0/P1 visual or functional defects.

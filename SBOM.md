# Software Bill of Materials (`SBOM.md`)

## 1. Stage 0 Baseline

- **Date:** 2026-12-13
- **Production Rust Crates:** `0` (workspace created in Stage `1.1.1`)
- **Production Dart Packages:** `0` (Flutter app created in Stage `1.1.2`)
- **Native Prebuilt Binaries (`native_deps.lock.json`):** `0` (pinned in Stage `1.1.2` / `2.1.1` / `6.1.1`)
- **Bundled AI/OCR Models:** `0`

## 2. Automated SBOM Generation Pipeline (Stage 1+ & Stage 9.4)

On every release build and PR touching lockfiles, CI will generate machine-readable **CycloneDX (`sbom.cdx.json`)** and **SPDX (`sbom.spdx.json`)** artifacts covering:
1. All Cargo crates from `Cargo.lock` (`cargo-cyclonedx` / `cargo-auditable`).
2. All Dart/Flutter packages from `app/pubspec.lock`.
3. All pinned prebuilt native libraries from `native_deps.lock.json` (version + SHA-256).
4. All bundled fonts and signed model manifest digests.

All generated SBOMs are published alongside standalone platform artifacts and `SHA256SUMS.txt` on GitHub Releases.

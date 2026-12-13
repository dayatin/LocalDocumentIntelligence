---
name: workflow-release
description: >-
  Reusable release preparation and artifact verification workflow. Use when
  preparing a release candidate, tagging a version, generating SBOM/checksums,
  or verifying standalone per-platform GitHub Release artifacts.
---

# Release Workflow

## Purpose
Ensure reproducible, audited, standalone per-platform releases across Android, iOS/iPadOS, Windows, Linux, and macOS with verified checksums, SBOMs, and transparent signing status.

## Invocation Conditions
- Preparing a tagged release (`vX.Y.Z` / `vX.Y.Z-rc.N`) or running Stage 9 / Stage 10 release checks.

## Instructions
1. Verify all target subphases in `PROJECT_STATUS.md` are `APPROVED` and all CI quality gates (`cargo-deny`, tests, coverage, offline isolation) are green on `main`.
2. Verify `native_deps.lock.json`, `Cargo.lock`, `pubspec.lock`, `THIRD_PARTY_NOTICES.md`, and `CHANGELOG.md` are up to date for the release version.
3. Trigger the GitHub Actions release workflow (all platforms or selected targets) producing **separate standalone artifacts per platform** (`.apk`/`.aab`, `.ipa`/`.xcarchive`, `.exe`/`.msix`, `.AppImage`/`.deb`, `.dmg`) — zero nested multi-platform ZIPs.
4. Generate CycloneDX/SPDX SBOMs and `SHA256SUMS.txt`; verify signing/notarization status (clearly disclosing any unsigned CI targets when secrets are absent).
5. Download and verify artifact SHA-256 hashes and run clean-environment install smoke tests before publishing final release notes.

## Tools
- `git tag`, GitHub Actions workflows, SHA-256 checksum utilities, SBOM generator.

## Constraints
- Never publish or claim a passing platform build without actual build & verification evidence.
- Never bundle multiple platforms inside a single nested ZIP archive.

## Expected Outputs
- Verified standalone per-platform artifacts, `SHA256SUMS.txt`, SBOMs, and updated `CHANGELOG.md` / `RELEASE.md`.

## Validation Checklist
- [ ] All CI quality, security, license, and offline-isolation gates green.
- [ ] Separate standalone artifact verified for every targeted platform.
- [ ] `SHA256SUMS.txt` and SBOMs generated and verified.
- [ ] Signing status and any runner limitations transparently disclosed.

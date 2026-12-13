---
name: github-actions-release
description: >-
  Use this skill when creating or maintaining GitHub Actions CI/CD workflows,
  per-platform build matrices, SBOM generation, release signing, or GitHub
  Release automation in .github/workflows/.
---

# GitHub Actions and Release Automation

## Purpose
Maintain reproducible, secure, cross-platform CI/CD and GitHub Release workflows producing standalone per-platform artifacts (`REQ-REL-001`..`006`).

## Invocation Conditions
- Authoring or editing `.github/workflows/*.yml`, release scripts, SBOM generators, or branch-protection configs.
- Preparing tagged releases (`vX.Y.Z`) and verifying release artifacts.

## Instructions
1. Pin GitHub Actions by full commit SHA (or verified major tag with comment) and pin toolchains (Rust, Flutter, NDK) and `native_deps.lock.json` versions for reproducibility.
2. Provide `workflow_dispatch` inputs allowing maintainers to build **all platforms** or **selected individual targets** (`android`, `ios`, `windows`, `linux`, `macos`).
3. Upload **separate standalone artifacts per platform** (`.apk`/`.aab`, `.ipa`/`.xcarchive`, `.exe`/`.msix`, `.AppImage`/`.deb`, `.dmg`) plus `SHA256SUMS.txt` and CycloneDX/SPDX SBOMs — **never package all platforms inside a single nested ZIP**.
4. Gate merges on: `cargo fmt/clippy/test`, `flutter analyze/test`, `cargo-deny`, coverage threshold, and Linux `unshare -n` offline network-isolation test.
5. Clearly separate secret-gated signing/notarization steps from unsigned verification builds so forks and PRs build transparently.
6. Validate workflows locally (YAML lint, local Rust/Flutter test run) before pushing.

## Tools
- `git`, GitHub Actions YAML, `cargo-deny`, CycloneDX/SPDX generators, checksum utilities.

## Constraints
- Never report a successful CI/platform build without actual execution evidence.
- Never commit signing keys, keystores, certificates, or secrets into the repository.

## Expected Outputs
- Validated `.github/workflows/*.yml` files, reproducible build scripts, and updated `RELEASE.md`.

## Validation Checklist
- [ ] Workflows support both build-all and per-platform target selection.
- [ ] Each platform produces a standalone artifact (zero nested platform ZIPs).
- [ ] Dependency/license (`cargo-deny`) and SBOM steps included.
- [ ] Runner limitations and required signing secrets clearly documented in `RELEASE.md`.

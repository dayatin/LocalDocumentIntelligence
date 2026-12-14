# Release & Packaging Procedures (`RELEASE.md`)

**Requirements Covered:** `REQ-REL-001`..`006`, `REQ-PLAT-001`..`005`

## 1. Standalone Per-Platform Artifact Policy

- Every target platform MUST be built and published as its **own separate standalone artifact** on GitHub Releases.
- **NEVER** package multiple platform builds inside an outer nested ZIP archive.
- Workflows MUST support building **all platforms** or **selected individual targets** via `workflow_dispatch`.

| Platform | Runner | Standalone Release Artifact(s) | Signing / Notarization Requirements |
|---|---|---|---|
| **Android** | `ubuntu-24.04` | `docintel-<ver>-android-arm64.apk`, `docintel-<ver>-android.aab` | Requires `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEY_ALIAS`, `ANDROID_KEY_PASSWORD`, `ANDROID_STORE_PASSWORD` (unsigned CI fallback: Gradle `debug` signing config). |
| **iOS / iPadOS** | `macos-15` | `docintel-<ver>-ios-arm64.ipa` (signed) or `.xcarchive.tar.gz` (unsigned release) | Requires `IOS_CERTIFICATE_P12_BASE64`, `IOS_CERTIFICATE_PASSWORD`, `IOS_PROVISIONING_PROFILE_BASE64`, `IOS_EXPORT_OPTIONS_PLIST_BASE64` (unsigned fallback: `--no-codesign` `.xcarchive`, packaged as standalone `.xcarchive.tar.gz` on Release). |
| **Windows (x64)** | `windows-latest` | `docintel-<ver>-windows-x64-setup.exe` | Requires `WINDOWS_CODESIGN_PFX_BASE64`, `WINDOWS_CODESIGN_PASSWORD`, optional `WINDOWS_TIMESTAMP_URL` (unsigned fallback: unsigned Inno Setup `.exe`). |
| **Linux (x64)** | `ubuntu-24.04` | `docintel-<ver>-linux-x64.deb` (+ optional `.deb.asc`) | Optional `LINUX_GPG_PRIVATE_KEY` & `LINUX_GPG_PASSPHRASE` for detached GPG armor `.asc` signature (unsigned fallback: unsigned `.deb`). |
| **macOS** | `macos-15` | `docintel-<ver>-macos-arm64.dmg` | Requires `MACOS_CERTIFICATE_P12_BASE64`, `MACOS_CERTIFICATE_PASSWORD` + notarization (`APPLE_NOTARY_KEY_ID`, `APPLE_NOTARY_ISSUER_ID`, `APPLE_NOTARY_KEY_P8_BASE64`); fallback: ad-hoc `codesign --sign -`. |

## 2. Secret-Gated Signing, Ephemeral Hygiene & Fallback Rules (`REQ-REL-005`)

1. **Zero Secret Leakage:** Signing certificates, keystores, keychains, `key.properties`, `.pfx`, `.p8`, and `GNUPGHOME` directories are decoded exclusively from GitHub Actions `secrets.*` environment variables into temporary/ephemeral runner locations and deleted unconditionally in `if: always()` cleanup steps.
2. **Fork & PR Transparency (`UNSIGNED_FALLBACK`):** When platform signing secrets are absent (e.g., fork PRs or non-release CI runs), [.github/workflows/build-platforms.yml](.github/workflows/build-platforms.yml) logs `UNSIGNED_FALLBACK: ...` and completes cleanly with debug/ad-hoc/unsigned standalone artifacts rather than failing.
3. **Automated Contract Verification:** Run `python scripts/verify_signing_workflow.py` locally or in CI to assert all 5 OS jobs keep secret guards, `if: always()` cleanup steps, `UNSIGNED_FALLBACK` paths, `workflow_call` secret bindings, and valid `app/android/app/build.gradle.kts` / Debian / Inno Setup packaging outputs.

## 3. Release Verification Checklist

1. Confirm all target subphases are `APPROVED` in `PROJECT_STATUS.md`.
2. Confirm all CI gates are green: `rust-ci`, `flutter-ci`, `rust-coverage`, `flutter-coverage`, `offline-isolation-gate`, and `sbom-license-audit`.
3. Verify `Cargo.lock`, `app/pubspec.lock`, `native_deps.lock.json`, `THIRD_PARTY_NOTICES.md`, `SBOM.md`, and `CHANGELOG.md` are synchronized.
4. Run `python scripts/verify_signing_workflow.py` cleanly before tagging a release (`git tag -a vX.Y.Z -m "Release vX.Y.Z"`).
5. Publish standalone per-platform artifacts, CycloneDX/SPDX SBOMs, and `SHA256SUMS.txt` on GitHub Releases, then download and verify via `python scripts/verify_release_install.py --verify-dir dist/release --test-local-clean-env` and clean-environment OS smoke tests before marking the release public.

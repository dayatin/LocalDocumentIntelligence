# Release & Packaging Procedures (`RELEASE.md`)

**Requirements Covered:** `REQ-REL-001`..`006`, `REQ-PLAT-001`..`005`

## 1. Standalone Per-Platform Artifact Policy

- Every target platform MUST be built and published as its **own separate standalone artifact** on GitHub Releases.
- **NEVER** package multiple platform builds inside an outer nested ZIP archive.
- Workflows MUST support building **all platforms** or **selected individual targets** via `workflow_dispatch`.

| Platform | Runner | Standalone Release Artifact(s) | Signing / Notarization Requirements |
|---|---|---|---|
| **Android** | `ubuntu-24.04` | `docintel-<ver>-android-arm64.apk`, `docintel-<ver>-android.aab` | Requires `ANDROID_KEYSTORE_BASE64`, alias & passwords (unsigned/debug fallback in PRs). |
| **iOS / iPadOS** | `macos-15` | `docintel-<ver>-ios.ipa` (signed) or `.xcarchive` (unsigned CI) | Requires Apple Distribution `.p12`, provisioning profile & Team ID secrets. |
| **Windows (x64)** | `windows-latest` | `docintel-<ver>-windows-x64-setup.exe` / `.msix` | Optional Authenticode cert secret (unsigned fallback clearly disclosed). |
| **Linux (x64)** | `ubuntu-24.04` | `docintel-<ver>-linux-x64.AppImage`, `.deb` | Optional GPG detached signature. |
| **macOS** | `macos-15` | `docintel-<ver>-macos-universal.dmg` (or `arm64.dmg`) | Requires Apple Developer ID `.p12` + notarization credentials (ad-hoc signed fallback clearly disclosed). |

## 2. Release Verification Checklist

1. Confirm all target subphases are `APPROVED` in `PROJECT_STATUS.md`.
2. Confirm all CI gates are green: `rust-ci`, `flutter-ci`, `cargo-deny`, `>=95%` coverage gate, and Linux `unshare -n` offline network-isolation test.
3. Verify `Cargo.lock`, `app/pubspec.lock`, `native_deps.lock.json`, `THIRD_PARTY_NOTICES.md`, and `CHANGELOG.md` are synchronized.
4. Tag release (`git tag -a vX.Y.Z -m "Release vX.Y.Z"`) and run GitHub Release automation generating standalone artifacts, CycloneDX/SPDX SBOMs, and `SHA256SUMS.txt`.
5. Download and verify `SHA256SUMS.txt` and run clean-environment installation smoke tests before marking release public.

---
name: cross-platform-packaging
description: >-
  Use this skill when configuring platform runners, native library bundling
  (PDFium, ONNX Runtime, Rust FFI), OS permissions/entitlements, or standalone
  installers across Android, iOS/iPadOS, Windows, Linux, and macOS.
---

# Cross-Platform Packaging

## Purpose
Package the Flutter app, Rust FFI library, and pinned native dependencies into clean, standalone, per-platform artifacts for Android, iOS/iPadOS, Windows, Linux, and macOS (`0.2.1`).

## Invocation Conditions
- Editing `android/`, `ios/`, `windows/`, `linux/`, `macos/` runner configs, CMake/Gradle/CocoaPods/SwiftPM scripts, or `native_deps.lock.json`.
- Preparing standalone platform installers (`.apk`/`.aab`, `.ipa`/`.xcarchive`, `.exe`/`.msix`, `.AppImage`/`.deb`, `.dmg`).

## Instructions
1. Resolve all prebuilt native libraries (PDFium, ONNX Runtime) strictly from `native_deps.lock.json` and verify SHA-256 hashes before bundling.
2. Follow per-OS FFI linking contracts:
   - **Android:** `cdylib` (`libdocintel_core.so`) + `libpdfium.so` per ABI in `jniLibs/<abi>/`.
   - **iOS:** `staticlib` / signed `XCFramework` linked via SwiftPM/CocoaPods (no unsigned dylibs).
   - **Windows:** `x86_64-pc-windows-msvc` `docintel_core.dll` + `pdfium.dll` beside app `.exe`.
   - **Linux:** `libdocintel_core.so` + `libpdfium.so` in `lib/` with `$ORIGIN/lib` RPATH.
   - **macOS:** Signed `.dylib` / `XCFramework` in `.app/Contents/Frameworks/`.
3. Enforce minimal OS permissions (SAF on Android, `UIDocumentPicker` on iOS, App Sandbox bookmarks on macOS) and document SQLCipher encryption export compliance (`ITSAppUsesNonExemptEncryption`).
4. Produce **one standalone artifact per platform** — never nest platform builds inside an outer ZIP archive.

## Tools
- `flutter build`, `cargo-ndk`, `cmake`, Xcode/AppImage/Inno Setup (on respective OS runners).

## Constraints
- Never claim a platform build succeeded without actual build command output on that OS/runner.
- Clearly disclose unsigned/ad-hoc CI builds vs. secret-backed signed release builds.
- Keep base installer size <= 60 MB per ABI (excl. downloadable models).

## Expected Outputs
- Reproducible platform build configs and verified standalone platform artifacts with `SHA256SUMS.txt`.

## Validation Checklist
- [ ] All native binaries match pinned SHA-256 hashes in `native_deps.lock.json`.
- [ ] Standalone artifact installs and launches cleanly without missing DLL/SO/dylib errors.
- [ ] Base installer size <= 60 MB per ABI.
- [ ] No nested multi-platform ZIP archives produced.

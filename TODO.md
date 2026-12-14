# Project TODO & Known Issues (`TODO.md`)

> **APPEND-ONLY POLICY:** Never delete or overwrite historical entries in this file. Record completions, status changes, or corrections as new dated additions below.

---

## 2026-12-13 — Stage 0 Baseline (Subphase `0.3.5`)

- [ ] `[ENV-001]` Add `C:\flutter\bin` to Windows user `PATH` (currently off-PATH; Flutter `3.44.6` / Dart `3.12.2` verified at `C:\flutter\bin`). Needed before Stage `1.2`.
- [ ] `[ENV-002]` Install Visual Studio 2022 C++ Build Tools ("Desktop development with C++") and Rust target `x86_64-pc-windows-msvc` for local Windows desktop Flutter + Rust FFI builds. Needed before Stage `1.2`.
- [ ] `[ENV-003]` Install Android SDK/NDK locally if local Android device builds are desired (otherwise verified on GitHub Actions `ubuntu-24.04` runner).
- [ ] `[GOV-001]` Configure remote GitHub repository (`git remote add origin <url>`) and enable branch protection rules per `.github/BRANCH_PROTECTION.md`.
- [ ] `[STAGE-1]` Begin Stage 1 (`1.1.1`: Cargo workspace & 11 crate skeletons + `deny.toml`) upon explicit user approval of Stage 0 completion.

## 2026-12-13 — Subphase `1.4.1`

- [ ] `[ENV-004]` Enable Windows Developer Mode (`start ms-settings:developers`) so Flutter Windows builds with plugins (`path_provider`, `file_selector`) can create symlinks (noticed during `flutter pub add` in `1.4.1`).

## 2026-12-13 — Subphase `1.5.2`

- [ ] `[SEC-001]` Evaluate prebuilt OpenSSL (`OPENSSL_DIR`) or Strawberry Perl in CI if page-level `--features sqlcipher` builds are enabled on Windows/Linux (`sqlcipher-src` carries `WTFPL` in Cargo metadata; pure-Rust AES-256-GCM `SealedDatabaseSession` is the verified default per `ADR-010`).
- [ ] `[ENV-005]` Connect `SecureKeyProvider` to OS secure storage plugins (`flutter_secure_storage` / DPAPI / Keychain / Keystore / Secret Service) when wiring user unlock flows in Stage `7.8`.

## 2026-12-13 — Subphase `2.4.1`

- [ ] `[ENV-006]` Enable `cargo-llvm-cov` coverage enforcement on Linux/macOS/Windows-MSVC CI runners in Stage `9.3` (local Windows `stable-x86_64-pc-windows-gnu` toolchain lacks `profiler_builtins`).


## 2026-12-14 — Subphase `10.3.1`

- [ ] `[SBOM-001]` Update `scripts/generate_sbom.py::load_native_components()` to read `native_deps.lock.json` under `artifacts.{pdfium,onnxruntime}.targets` (`sha256` / `archive_sha256`) and re-sync `THIRD_PARTY_NOTICES.md` during Subphase `10.7.1`.


## 2026-12-14 — Subphase `10.7.1`

- [x] `[SBOM-001]` Resolved in Subphase `10.7.1`: `scripts/generate_sbom.py::load_native_components()` now reads `native_deps.lock.json` under `artifacts.{pdfium,onnxruntime}.targets` (`sha256` / `lib_sha256` / `archive_sha256`) with explicit `PODSPEC_OPT_GRACEFUL_CPU_FALLBACK` skip and fail-closed violation reporting; regenerated `THIRD_PARTY_NOTICES.md` and SBOMs (`382` CycloneDX components / `383` SPDX packages incl. `11` pinned native binaries, `0` policy violations).

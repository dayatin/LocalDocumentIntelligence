# Software Bill of Materials (`SBOM.md`)

## 1. Historical Stage 0 Baseline

- **Date:** 2026-12-13
- **Production Rust Crates:** `0` (workspace created in Stage `1.1.1`)
- **Production Dart Packages:** `0` (Flutter app created in Stage `1.1.2`)
- **Native Prebuilt Binaries (`native_deps.lock.json`):** `0` (pinned in Stage `1.1.2` / `2.1.1` / `6.1.1`)
- **Bundled AI/OCR Models:** `0`

## 2. Automated SBOM Generation Pipeline (Stage 9.4)

On every push, PR to `main`, and release build, the `sbom-license-audit` job in [.github/workflows/ci.yml](.github/workflows/ci.yml) runs `cargo deny --offline check` and `python scripts/generate_sbom.py --check-policy --check-notices` to generate schema-compliant **CycloneDX 1.5 (`dist/sbom/sbom.cdx.json`)** and **SPDX 2.3 (`dist/sbom/sbom.spdx.json`)** artifacts plus synchronized notices covering:
1. All Cargo workspace and third-party crates from `Cargo.lock` (`cargo metadata --format-version 1 --locked --offline`).
2. All Dart/Flutter packages from `app/pubspec.lock` and local pub-cache `LICENSE` headers.
3. All SHA-256 pinned prebuilt native libraries from `native_deps.lock.json` (`PDFium chromium/8206`, `ONNX Runtime 1.23.2`).
4. The static typography fallback catalog contract (`noto-fallback-catalog`, `OFL-1.1`).

Run locally anytime via `python scripts/generate_sbom.py --check-policy --check-notices` (pass `--write-notices` when lockfiles intentionally change to refresh [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)). All generated SBOMs are published alongside standalone platform artifacts and `SHA256SUMS.txt` on GitHub Releases.

## 3. Verified Production Inventory (`v1.0.0`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `1.0.0`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `noto-fallback-catalog` `OFL-1.1`), `167` dependency graph nodes.
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@1.0.0`) and `679` relationships.
- **Policy Status:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check --hide-inclusion-graph`: `advisories ok, bans ok, licenses ok, sources ok`).

## 4. Verified Production Inventory (`v1.3.2`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `1.3.2`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 1.3.2`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@1.3.2`) and `679` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check --hide-inclusion-graph`), `python scripts/verify_signing_workflow.py` ok, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.

## 5. Verified Production Inventory (`v2.0.0`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.0.0`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.0.0`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.0.0`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.


## 6. Verified Production Inventory (`v2.0.1`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.0.1`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.0.1`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.0.1`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.


## 7. Verified Production Inventory (`v2.0.2`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.0.2`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.0.2`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.0.2`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.


## 8. Verified Production Inventory (`v2.0.3`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.0.3`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.0.3`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.0.3`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.


## 9. Verified Production Inventory (`v2.1.0`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.1.0`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.1.0`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.1.0`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.

## 10. Verified Production Inventory (`v2.2.0`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.2.0`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.2.0`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.2.0`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.


## 11. Verified Production Inventory (`v2.2.1`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.2.1`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.2.1`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.2.1`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.


## 12. Verified Production Inventory (`v2.2.2`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.2.2`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.2.2`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.2.2`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.


## 13. Verified Production Inventory (`v2.2.3`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.2.3`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.2.3`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.2.3`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.


## 14. Verified Production Inventory (`v2.2.4`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.2.4`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.2.4`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.2.4`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.


## 15. Verified Production Inventory (`v2.2.5`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.2.5`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.2.5`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.2.5`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.


## 16. Verified Production Inventory (`v2.2.8`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.2.8`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.2.8`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.2.8`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.


## 17. Verified Production Inventory (`v2.3.0`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.3.0`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.3.0`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.3.0`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.



## 18. Verified Production Inventory (`v2.4.0`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.4.0`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.4.0`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.4.0`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.

## 19. Verified Production Inventory (`v2.4.1`)

- **CycloneDX 1.5 Components (`dist/sbom/sbom.cdx.json`):** `384` total (`11` workspace crates at `2.4.1`, external Cargo crates from `Cargo.lock`, `106` Dart/Flutter packages, SHA-256 pinned native binaries across `PDFium chromium/8206` & `ONNX Runtime 1.23.2` incl. `android-x86_64`, plus `docintel-bundled-fonts-catalog` `Roboto Apache-2.0` / `PT Serif OFL-1.1` / `IBM Plex Mono OFL-1.1`), `167` dependency graph nodes (`metadata.component.version = 2.4.1`).
- **SPDX 2.3 Packages (`dist/sbom/sbom.spdx.json`):** `385` packages (incl. root `docintel@2.4.1`) and `685` relationships.
- **Policy & Signing Contracts:** `0` Tier 1–3 license or isolation violations (`cargo deny --offline check`), `python scripts/verify_signing_workflow.py` ok, `python scripts/verify_platform_matrix.py` `5/5` passed, and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) synchronized with `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json`.
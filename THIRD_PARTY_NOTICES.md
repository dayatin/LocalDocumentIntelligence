# Third-Party Notices (`THIRD_PARTY_NOTICES.md`)

This file tracks all third-party libraries, native binaries, embedded fonts, and AI/OCR models bundled with or downloaded by the platform, in compliance with our Tier 1–3 License Policy ([docs/audit/0.1.3-dependency-licensing-security-audit.md](docs/audit/0.1.3-dependency-licensing-security-audit.md)).

## Current Bundled Dependencies (End of Stage 0)

- **Count:** `1` pinned native C/C++ library (`PDFium chromium/8206` via `native_deps.lock.json`) + Cargo/Pub workspace lockfiles (`Cargo.lock`, `app/pubspec.lock`).

## Planned Core Stack Attribution Registry (Populated Automatically on Stage 1+ Lockfiles)

| Component | License (SPDX) | Integration Stage | Attribution Status |
|---|---|---|---|
| Flutter & Dart SDK | `BSD-3-Clause` | Stage 1.1 | Planned |
| `flutter_rust_bridge` | `MIT` | Stage 1.3 | Planned |
| PDFium & `pdfium-render` | `Apache-2.0 AND BSD-3-Clause` / `MIT OR Apache-2.0` | Stage 2.1 | Pinned (`chromium/8206` in `native_deps.lock.json`, `pdfium-render 0.9.7`) |
| `lopdf` / `pdf-writer` | `MIT` / `MIT OR Apache-2.0` | Stage 2.1 | Pinned (`lopdf 0.48`, `pdf-writer 0.15` in `Cargo.lock`) |
| Rust image crates (`image`, `imageproc`, `fast_image_resize`, `ndarray`, `rayon`) | `MIT OR Apache-2.0` | Stage 3.1 | Planned |
| ONNX Runtime & `ort` | `MIT` / `Apache-2.0` | Stage 6.1 | Planned |
| PaddleOCR ONNX Models & optional Tesseract | `Apache-2.0` / `BSD-2-Clause` | Stage 4.1 | Planned |
| SQLite (`rusqlite`) & optional SQLCipher | `blessing` / `MIT` / `BSD-3-Clause` | Stage 1.5 | Planned |
| Fallback Fonts (Noto Sans / Noto Serif / Noto Sans Mono fallbacks & SFNT loader) | `OFL-1.1` | Stage 5.3 | Active (`crates/docintel-reconstruct/src/typography.rs`, SPDX `OFL-1.1` verified) |

*Automated notice generation (`cargo-about` + Flutter `LicenseRegistry`) will keep this file synchronized in CI starting in Stage 9.4.*

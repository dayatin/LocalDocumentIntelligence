# Third-Party Notices (`THIRD_PARTY_NOTICES.md`)

This file is automatically synchronized by `scripts/generate_sbom.py` from `Cargo.lock`, `app/pubspec.lock`, and `native_deps.lock.json` under our Tier 1-3 License Policy ([docs/audit/0.1.3-dependency-licensing-security-audit.md](docs/audit/0.1.3-dependency-licensing-security-audit.md)).

## Lockfile Inventory Summary

- **Lockfile SHA-256 Fingerprint:** `5b5b4a5f1794abfe28a35c3c5538f0ef45a7f63ca9079092c7893cfccc8dd55b`
- **External Rust Crates (`Cargo.lock`):** `254`
- **Dart / Flutter Packages (`app/pubspec.lock`):** `106`
- **Pinned Native Binaries (`native_deps.lock.json`):** `12`
- **Bundled Typography Fallback Catalog:** `Roboto` (`Apache-2.0`), `PT Serif` (`OFL-1.1`), `IBM Plex Mono` (`OFL-1.1`)

## SPDX License Breakdown

| SPDX License | Component Count | Policy Tier |
|---|---:|---|
| `MIT OR Apache-2.0` | 140 | Tier 1/2 Approved |
| `BSD-3-Clause` | 97 | Tier 1/2 Approved |
| `MIT` | 45 | Tier 1/2 Approved |
| `Apache-2.0 OR MIT` | 23 | Tier 1/2 Approved |
| `Apache-2.0` | 19 | Tier 1/2 Approved |
| `MIT/Apache-2.0` | 19 | Tier 1/2 Approved |
| `Apache-2.0 AND BSD-3-Clause` | 6 | Tier 1/2 Approved |
| `Unlicense OR MIT` | 5 | Tier 1/2 Approved |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 3 | Tier 1/2 Approved |
| `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 3 | Tier 1/2 Approved |
| `Apache-2.0/MIT` | 2 | Tier 1/2 Approved |
| `BSD-2-Clause OR Apache-2.0 OR MIT` | 2 | Tier 1/2 Approved |
| `BSD-3-Clause OR Apache-2.0` | 2 | Tier 1/2 Approved |
| `MIT OR Apache-2.0 OR Zlib` | 2 | Tier 1/2 Approved |
| `MIT OR Zlib OR Apache-2.0` | 2 | Tier 1/2 Approved |
| `Unlicense/MIT` | 2 | Tier 1/2 Approved |
| `Zlib` | 2 | Tier 1/2 Approved |
| `Zlib OR Apache-2.0 OR MIT` | 2 | Tier 1/2 Approved |
| `(Apache-2.0 OR MIT) AND BSD-3-Clause` | 1 | Tier 1/2 Approved |
| `0BSD OR MIT OR Apache-2.0` | 1 | Tier 1/2 Approved |
| `Apache-2.0 AND OFL-1.1` | 1 | Tier 1/2 Approved |
| `Apache-2.0 OR BSL-1.0` | 1 | Tier 1/2 Approved |
| `BSD-3-Clause/MIT` | 1 | Tier 1/2 Approved |
| `ISC` | 1 | Tier 1/2 Approved |
| `MIT OR Apache-2.0 OR BSD-1-Clause` | 1 | Tier 1/2 Approved |
| `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | 1 | Tier 1/2 Approved |

## Pinned Native Prebuilt Libraries (`native_deps.lock.json`)

| Binary Target | Version | SPDX License | SHA-256 Digest |
|---|---|---|---|
| `pdfium-android-arm64-v8a` | `chromium/8206` | `Apache-2.0 AND BSD-3-Clause` | `d8112248d71d55a8a6d95377ae3fb9a683fdc795f29577d41c11fc6d9646ff9f` |
| `pdfium-android-x86_64` | `chromium/8206` | `Apache-2.0 AND BSD-3-Clause` | `19d6d72a623590912d43ffddbdc07fc34904d91932c143f2b7829b182a2b9ce0` |
| `pdfium-ios-arm64` | `chromium/8206` | `Apache-2.0 AND BSD-3-Clause` | `ad59aa2301ce0d893b12007cbdb879b44f188d15ffeed147f6175cd2439b1819` |
| `pdfium-linux-x86_64` | `chromium/8206` | `Apache-2.0 AND BSD-3-Clause` | `d9a0530e58ba813240eb699ad47c1c699e4dd6f967941b4a76ca1e9e61f38d89` |
| `pdfium-macos-universal` | `chromium/8206` | `Apache-2.0 AND BSD-3-Clause` | `e10ba3e47c70dbd9d16f087d132568d543d3bc8bf243136e66aa853323318bbf` |
| `pdfium-windows-x86_64` | `chromium/8206` | `Apache-2.0 AND BSD-3-Clause` | `6b24b1d1247e2471ef90042546ec8500bffc3d6948b03c367bc148e87dd45489` |
| `onnxruntime-android-arm64-v8a` | `1.23.2` | `MIT` | `e40f09d07dc53726b8bfbf48a7907673b8f86718a057655a62790a39874a7302` |
| `onnxruntime-android-x86_64` | `1.23.2` | `MIT` | `972c17c056eaae946a415d9efdd8018b729639974df075e495f0092441478fb7` |
| `onnxruntime-linux-x86_64` | `1.23.2` | `MIT` | `718c3fb0785d5ea06061b92c32ce4ad35be1bd4c71ae6192efe06f1ab21f0f8a` |
| `onnxruntime-macos-arm64` | `1.23.2` | `MIT` | `92500010659b052368797e30c1841956b0efd699a8061ef8b3b25f27449c86e7` |
| `onnxruntime-macos-x86_64` | `1.23.2` | `MIT` | `41e7960eccef34f60ca21d091d37bc97d0e70a0b4ce902babf5f795a76e1af74` |
| `onnxruntime-windows-x86_64` | `1.23.2` | `MIT` | `462ea8e85b881b26388c595f96b1b9b39e57565aa4725fe29136695c1ead179f` |

## Rust Crate Attributions (`Cargo.lock`)

| Crate | Version | SPDX License |
|---|---|---|
| `addr2line` | `0.27.1` | `Apache-2.0 OR MIT` |
| `adler2` | `2.0.1` | `0BSD OR MIT OR Apache-2.0` |
| `aead` | `0.5.2` | `MIT OR Apache-2.0` |
| `aes` | `0.8.4` | `MIT OR Apache-2.0` |
| `aes` | `0.9.4` | `MIT OR Apache-2.0` |
| `aes-gcm` | `0.10.3` | `Apache-2.0 OR MIT` |
| `aho-corasick` | `1.1.5` | `Unlicense OR MIT` |
| `allo-isolate` | `0.1.27` | `Apache-2.0` |
| `alloc-no-stdlib` | `2.0.4` | `BSD-3-Clause` |
| `alloc-stdlib` | `0.2.4` | `BSD-3-Clause` |
| `android_log-sys` | `0.3.2` | `MIT OR Apache-2.0` |
| `android_logger` | `0.15.1` | `MIT OR Apache-2.0` |
| `anes` | `0.1.6` | `MIT OR Apache-2.0` |
| `anstyle` | `1.0.15` | `MIT OR Apache-2.0` |
| `anyhow` | `1.0.105` | `MIT OR Apache-2.0` |
| `atomic` | `0.5.3` | `Apache-2.0/MIT` |
| `autocfg` | `1.5.1` | `Apache-2.0 OR MIT` |
| `backtrace` | `0.3.77` | `MIT OR Apache-2.0` |
| `base64` | `0.23.1` | `MIT OR Apache-2.0` |
| `base64ct` | `1.8.3` | `Apache-2.0 OR MIT` |
| `bitflags` | `2.13.2` | `MIT OR Apache-2.0` |
| `block-buffer` | `0.10.4` | `MIT OR Apache-2.0` |
| `block-buffer` | `0.12.2` | `MIT OR Apache-2.0` |
| `block-padding` | `0.4.2` | `MIT OR Apache-2.0` |
| `brotli-decompressor` | `5.0.3` | `BSD-3-Clause/MIT` |
| `build-target` | `0.4.0` | `MIT` |
| `bumpalo` | `3.20.4` | `MIT OR Apache-2.0` |
| `bytemuck` | `1.25.2` | `Zlib OR Apache-2.0 OR MIT` |
| `byteorder` | `1.5.1` | `Unlicense OR MIT` |
| `byteorder-lite` | `0.1.0` | `Unlicense OR MIT` |
| `bytes` | `1.12.2` | `MIT` |
| `cast` | `0.3.0` | `MIT OR Apache-2.0` |
| `cbc` | `0.2.1` | `MIT OR Apache-2.0` |
| `cc` | `1.14.0` | `MIT OR Apache-2.0` |
| `cfg-if` | `1.0.5` | `MIT OR Apache-2.0` |
| `ciborium` | `0.2.2` | `Apache-2.0` |
| `ciborium-io` | `0.2.2` | `Apache-2.0` |
| `ciborium-ll` | `0.2.2` | `Apache-2.0` |
| `cipher` | `0.4.4` | `MIT OR Apache-2.0` |
| `cipher` | `0.5.2` | `MIT OR Apache-2.0` |
| `clap` | `4.6.10` | `MIT OR Apache-2.0` |
| `clap_builder` | `4.6.10` | `MIT OR Apache-2.0` |
| `clap_lex` | `1.1.2` | `MIT OR Apache-2.0` |
| `console_error_panic_hook` | `0.1.7` | `Apache-2.0/MIT` |
| `console_log` | `1.1.0` | `MIT/Apache-2.0` |
| `const-oid` | `0.10.3` | `Apache-2.0 OR MIT` |
| `core-foundation` | `0.10.1` | `MIT OR Apache-2.0` |
| `core-foundation-sys` | `0.8.7` | `MIT OR Apache-2.0` |
| `core_detect` | `1.0.0` | `MIT/Apache-2.0` |
| `cpubits` | `0.1.1` | `MIT OR Apache-2.0` |
| `cpufeatures` | `0.2.17` | `MIT OR Apache-2.0` |
| `cpufeatures` | `0.3.2` | `MIT OR Apache-2.0` |
| `crc32fast` | `1.5.6` | `MIT OR Apache-2.0` |
| `criterion` | `0.5.1` | `Apache-2.0 OR MIT` |
| `criterion-plot` | `0.5.0` | `MIT/Apache-2.0` |
| `crunchy` | `0.2.4` | `MIT` |
| `crypto-common` | `0.1.7` | `MIT OR Apache-2.0` |
| `crypto-common` | `0.2.2` | `MIT OR Apache-2.0` |
| `ctr` | `0.9.2` | `MIT OR Apache-2.0` |
| `curve25519-dalek` | `5.1.0` | `BSD-3-Clause` |
| `curve25519-dalek-derive` | `0.1.1` | `MIT/Apache-2.0` |
| `dart-sys` | `4.1.5` | `MIT OR Apache-2.0` |
| `dashmap` | `5.5.3` | `MIT` |
| `delegate-attr` | `0.3.1` | `MIT` |
| `der` | `0.8.3` | `Apache-2.0 OR MIT` |
| `digest` | `0.10.7` | `MIT OR Apache-2.0` |
| `digest` | `0.11.3` | `MIT OR Apache-2.0` |
| `ecb` | `0.2.1` | `MIT OR Apache-2.0` |
| `ed25519` | `3.0.0` | `Apache-2.0 OR MIT` |
| `ed25519-dalek` | `3.0.0` | `BSD-3-Clause` |
| `either` | `1.19.0` | `MIT OR Apache-2.0` |
| `encoding_rs` | `0.8.44` | `(Apache-2.0 OR MIT) AND BSD-3-Clause` |
| `env_filter` | `0.1.4` | `MIT OR Apache-2.0` |
| `equivalent` | `1.0.3` | `Apache-2.0 OR MIT` |
| `errno` | `0.3.15` | `MIT OR Apache-2.0` |
| `fallible-iterator` | `0.3.0` | `MIT/Apache-2.0` |
| `fallible-streaming-iterator` | `0.1.9` | `MIT/Apache-2.0` |
| `fastrand` | `2.5.0` | `Apache-2.0 OR MIT` |
| `fax` | `0.2.7` | `MIT` |
| `fdeflate` | `0.3.7` | `MIT OR Apache-2.0` |
| `fiat-crypto` | `0.3.0` | `MIT OR Apache-2.0 OR BSD-1-Clause` |
| `find-msvc-tools` | `0.1.18` | `MIT OR Apache-2.0` |
| `flate2` | `1.1.11` | `MIT OR Apache-2.0` |
| `flutter_rust_bridge` | `2.12.0` | `MIT` |
| `flutter_rust_bridge_macros` | `2.12.0` | `MIT` |
| `foldhash` | `0.2.0` | `Zlib` |
| `foreign-types` | `0.3.2` | `MIT/Apache-2.0` |
| `foreign-types-shared` | `0.1.1` | `MIT/Apache-2.0` |
| `futures` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-channel` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-core` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-executor` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-io` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-macro` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-sink` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-task` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-util` | `0.3.34` | `MIT OR Apache-2.0` |
| `generic-array` | `0.14.7` | `MIT` |
| `getrandom` | `0.2.17` | `MIT OR Apache-2.0` |
| `getrandom` | `0.4.4` | `MIT OR Apache-2.0` |
| `ghash` | `0.5.1` | `Apache-2.0 OR MIT` |
| `gimli` | `0.34.1` | `MIT OR Apache-2.0` |
| `half` | `2.7.1` | `MIT OR Apache-2.0` |
| `hashbrown` | `0.14.5` | `MIT OR Apache-2.0` |
| `hashbrown` | `0.17.2` | `MIT OR Apache-2.0` |
| `hashlink` | `0.12.3` | `MIT OR Apache-2.0` |
| `hermit-abi` | `0.5.3` | `MIT OR Apache-2.0` |
| `hex` | `0.4.3` | `MIT OR Apache-2.0` |
| `http` | `1.6.0` | `MIT OR Apache-2.0` |
| `httparse` | `1.10.1` | `MIT OR Apache-2.0` |
| `hybrid-array` | `0.4.16` | `MIT OR Apache-2.0` |
| `image` | `0.25.10` | `MIT OR Apache-2.0` |
| `image-webp` | `0.2.4` | `MIT OR Apache-2.0` |
| `indexmap` | `2.15.0` | `Apache-2.0 OR MIT` |
| `inout` | `0.1.4` | `MIT OR Apache-2.0` |
| `inout` | `0.2.6` | `MIT OR Apache-2.0` |
| `is-terminal` | `0.4.17` | `MIT` |
| `itertools` | `0.10.5` | `MIT/Apache-2.0` |
| `itertools` | `0.15.0` | `MIT OR Apache-2.0` |
| `itoa` | `1.0.19` | `MIT OR Apache-2.0` |
| `js-sys` | `0.3.107` | `MIT OR Apache-2.0` |
| `lazy_static` | `1.5.1` | `MIT OR Apache-2.0` |
| `libc` | `0.2.191` | `MIT OR Apache-2.0` |
| `libloading` | `0.9.1` | `ISC` |
| `libsqlite3-sys` | `0.41.0` | `MIT` |
| `linux-raw-sys` | `0.12.1` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `lock_api` | `0.4.14` | `MIT OR Apache-2.0` |
| `log` | `0.4.35` | `MIT OR Apache-2.0` |
| `lopdf` | `0.48.0` | `MIT` |
| `matrixmultiply` | `0.3.11` | `MIT/Apache-2.0` |
| `maybe-owned` | `0.3.4` | `MIT OR Apache-2.0` |
| `md-5` | `0.10.6` | `MIT OR Apache-2.0` |
| `md-5` | `0.11.0` | `MIT OR Apache-2.0` |
| `memchr` | `2.8.4` | `Unlicense OR MIT` |
| `miniz_oxide` | `0.8.9` | `MIT OR Zlib OR Apache-2.0` |
| `miniz_oxide` | `0.9.1` | `MIT OR Zlib OR Apache-2.0` |
| `moxcms` | `0.8.2` | `BSD-3-Clause OR Apache-2.0` |
| `multiversion_no_op` | `1.0.0` | `Apache-2.0 OR MIT` |
| `native-tls` | `0.2.18` | `MIT OR Apache-2.0` |
| `ndarray` | `0.17.2` | `MIT OR Apache-2.0` |
| `nom` | `8.0.0` | `MIT` |
| `num-complex` | `0.4.6` | `MIT OR Apache-2.0` |
| `num-integer` | `0.1.47` | `MIT OR Apache-2.0` |
| `num-traits` | `0.2.19` | `MIT OR Apache-2.0` |
| `num_cpus` | `1.17.0` | `MIT OR Apache-2.0` |
| `object` | `0.40.0` | `Apache-2.0 OR MIT` |
| `once_cell` | `1.21.4` | `MIT OR Apache-2.0` |
| `oorandom` | `11.1.5` | `MIT` |
| `opaque-debug` | `0.3.1` | `MIT OR Apache-2.0` |
| `openssl` | `0.10.82` | `Apache-2.0` |
| `openssl-macros` | `0.1.2` | `MIT OR Apache-2.0` |
| `openssl-probe` | `0.2.2` | `MIT OR Apache-2.0` |
| `openssl-src` | `300.6.1+3.6.3` | `MIT/Apache-2.0` |
| `openssl-sys` | `0.9.118` | `MIT` |
| `ort` | `2.0.0-rc.15` | `MIT OR Apache-2.0` |
| `ort-sys` | `2.0.0-rc.15` | `MIT OR Apache-2.0` |
| `oslog` | `0.2.0` | `MIT` |
| `parking_lot_core` | `0.9.12` | `MIT OR Apache-2.0` |
| `pdf-writer` | `0.15.0` | `MIT OR Apache-2.0` |
| `pdfium-render` | `0.9.7` | `MIT OR Apache-2.0` |
| `pem-rfc7468` | `1.0.0` | `Apache-2.0 OR MIT` |
| `percent-encoding` | `2.3.2` | `MIT OR Apache-2.0` |
| `pin-project-lite` | `0.2.19` | `Apache-2.0 OR MIT` |
| `piston-float` | `1.0.1` | `MIT` |
| `pkg-config` | `0.3.34` | `MIT OR Apache-2.0` |
| `png` | `0.18.1` | `MIT OR Apache-2.0` |
| `polyval` | `0.6.2` | `Apache-2.0 OR MIT` |
| `portable-atomic` | `1.15.0` | `Apache-2.0 OR MIT` |
| `portable-atomic-util` | `0.2.8` | `Apache-2.0 OR MIT` |
| `proc-macro2` | `1.0.107` | `MIT OR Apache-2.0` |
| `pxfm` | `0.2.1` | `BSD-3-Clause OR Apache-2.0` |
| `quick-error` | `2.0.1` | `MIT/Apache-2.0` |
| `quote` | `1.0.47` | `MIT OR Apache-2.0` |
| `r-efi` | `7.2.0` | `MIT OR Apache-2.0 OR LGPL-2.1-or-later` |
| `rand_core` | `0.6.4` | `MIT OR Apache-2.0` |
| `rangemap` | `1.9.0` | `MIT/Apache-2.0` |
| `rawpointer` | `0.2.1` | `MIT/Apache-2.0` |
| `redox_syscall` | `0.5.18` | `MIT` |
| `regex` | `1.13.2` | `MIT OR Apache-2.0` |
| `regex-automata` | `0.4.19` | `MIT OR Apache-2.0` |
| `regex-syntax` | `0.8.12` | `MIT OR Apache-2.0` |
| `rusqlite` | `0.44.0` | `MIT` |
| `rustc-demangle` | `0.1.28` | `MIT/Apache-2.0` |
| `rustc_version` | `0.4.1` | `MIT OR Apache-2.0` |
| `rustix` | `1.1.6` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `rustls-pki-types` | `1.16.0` | `MIT OR Apache-2.0` |
| `rustversion` | `1.0.23` | `MIT OR Apache-2.0` |
| `ryu` | `1.0.23` | `Apache-2.0 OR BSL-1.0` |
| `same-file` | `1.0.6` | `Unlicense/MIT` |
| `schannel` | `0.1.31` | `MIT` |
| `scopeguard` | `1.2.0` | `MIT OR Apache-2.0` |
| `security-framework` | `3.7.0` | `MIT OR Apache-2.0` |
| `security-framework-sys` | `2.17.0` | `MIT OR Apache-2.0` |
| `semver` | `1.0.28` | `MIT OR Apache-2.0` |
| `serde` | `1.0.230` | `MIT OR Apache-2.0` |
| `serde_core` | `1.0.230` | `MIT OR Apache-2.0` |
| `serde_derive` | `1.0.230` | `MIT OR Apache-2.0` |
| `serde_json` | `1.0.157` | `MIT OR Apache-2.0` |
| `sha2` | `0.10.9` | `MIT OR Apache-2.0` |
| `sha2` | `0.11.3` | `MIT OR Apache-2.0` |
| `shlex` | `2.0.1` | `MIT OR Apache-2.0` |
| `signature` | `3.0.0` | `Apache-2.0 OR MIT` |
| `simd-adler32` | `0.3.10` | `MIT` |
| `simdutf8` | `0.1.5` | `MIT OR Apache-2.0` |
| `slab` | `0.4.12` | `MIT` |
| `smallvec` | `1.16.6` | `MIT OR Apache-2.0` |
| `stringprep` | `0.1.5` | `MIT/Apache-2.0` |
| `subtle` | `2.6.1` | `BSD-3-Clause` |
| `syn` | `2.0.119` | `MIT OR Apache-2.0` |
| `syn` | `3.0.10` | `MIT OR Apache-2.0` |
| `tempfile` | `3.27.0` | `MIT OR Apache-2.0` |
| `thiserror` | `2.0.21` | `MIT OR Apache-2.0` |
| `thiserror-impl` | `2.0.21` | `MIT OR Apache-2.0` |
| `threadpool` | `1.8.1` | `MIT/Apache-2.0` |
| `tiff` | `0.11.3` | `MIT` |
| `tinytemplate` | `1.2.1` | `Apache-2.0 OR MIT` |
| `tinyvec` | `1.13.3` | `Zlib OR Apache-2.0 OR MIT` |
| `tokio` | `1.54.2` | `MIT` |
| `tracing` | `0.1.44` | `MIT` |
| `tracing-core` | `0.1.37` | `MIT` |
| `typenum` | `1.20.1` | `MIT OR Apache-2.0` |
| `unicode-bidi` | `0.3.18` | `MIT OR Apache-2.0` |
| `unicode-ident` | `1.0.27` | `(MIT OR Apache-2.0) AND Unicode-3.0` |
| `unicode-normalization` | `0.1.26` | `(MIT OR Apache-2.0) AND Unicode-3.0` |
| `unicode-properties` | `0.1.5` | `(MIT OR Apache-2.0) AND Unicode-3.0` |
| `universal-hash` | `0.5.1` | `MIT OR Apache-2.0` |
| `ureq` | `3.6.0` | `MIT OR Apache-2.0` |
| `ureq-proto` | `0.7.2` | `MIT OR Apache-2.0` |
| `utf16string` | `0.2.0` | `MIT OR Apache-2.0` |
| `utf8-zero` | `0.8.1` | `MIT OR Apache-2.0` |
| `vcpkg` | `0.2.15` | `MIT/Apache-2.0` |
| `vecmath` | `1.0.0` | `MIT` |
| `version_check` | `0.9.5` | `MIT/Apache-2.0` |
| `walkdir` | `2.5.1` | `Unlicense/MIT` |
| `wasi` | `0.11.1+wasi-snapshot-preview1` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wasm-bindgen` | `0.2.130` | `MIT OR Apache-2.0` |
| `wasm-bindgen-futures` | `0.4.80` | `MIT OR Apache-2.0` |
| `wasm-bindgen-macro` | `0.2.130` | `MIT OR Apache-2.0` |
| `wasm-bindgen-macro-support` | `0.2.130` | `MIT OR Apache-2.0` |
| `wasm-bindgen-shared` | `0.2.130` | `MIT OR Apache-2.0` |
| `web-sys` | `0.3.107` | `MIT OR Apache-2.0` |
| `weezl` | `0.1.12` | `MIT OR Apache-2.0` |
| `weezl` | `0.2.1` | `MIT OR Apache-2.0` |
| `winapi-util` | `0.1.11` | `Unlicense OR MIT` |
| `windows-link` | `0.2.1` | `MIT OR Apache-2.0` |
| `windows-sys` | `0.61.2` | `MIT OR Apache-2.0` |
| `zerocopy` | `0.8.66` | `BSD-2-Clause OR Apache-2.0 OR MIT` |
| `zerocopy-derive` | `0.8.66` | `BSD-2-Clause OR Apache-2.0 OR MIT` |
| `zeroize` | `1.9.2` | `Apache-2.0 OR MIT` |
| `zeroize_derive` | `1.5.0` | `Apache-2.0 OR MIT` |
| `zlib-rs` | `0.6.9` | `Zlib` |
| `zmij` | `1.0.23` | `MIT` |
| `zune-core` | `0.5.4` | `MIT OR Apache-2.0 OR Zlib` |
| `zune-jpeg` | `0.5.15` | `MIT OR Apache-2.0 OR Zlib` |

## Flutter / Dart Package Attributions (`app/pubspec.lock`)

| Package | Version | SPDX License |
|---|---|---|
| `_fe_analyzer_shared` | `96.0.0` | `BSD-3-Clause` |
| `analyzer` | `10.2.0` | `BSD-3-Clause` |
| `args` | `2.7.0` | `BSD-3-Clause` |
| `async` | `2.13.1` | `BSD-3-Clause` |
| `boolean_selector` | `2.1.2` | `BSD-3-Clause` |
| `build` | `4.0.7` | `BSD-3-Clause` |
| `build_cli_annotations` | `2.1.1` | `MIT` |
| `build_config` | `1.3.3` | `BSD-3-Clause` |
| `build_daemon` | `4.1.7` | `BSD-3-Clause` |
| `build_runner` | `2.15.1` | `BSD-3-Clause` |
| `built_collection` | `5.1.2` | `BSD-3-Clause` |
| `built_value` | `8.13.1` | `BSD-3-Clause` |
| `characters` | `1.4.1` | `BSD-3-Clause` |
| `checked_yaml` | `2.0.4` | `BSD-3-Clause` |
| `clock` | `1.1.2` | `Apache-2.0` |
| `code_assets` | `1.2.1` | `BSD-3-Clause` |
| `collection` | `1.19.1` | `BSD-3-Clause` |
| `convert` | `3.1.2` | `BSD-3-Clause` |
| `cross_file` | `0.3.5+5` | `BSD-3-Clause` |
| `crypto` | `3.0.8` | `BSD-3-Clause` |
| `cupertino_icons` | `1.0.9` | `MIT` |
| `cupertino_ui` | `1.0.2` | `BSD-3-Clause` |
| `dart_style` | `3.1.7` | `BSD-3-Clause` |
| `fake_async` | `1.3.3` | `Apache-2.0` |
| `ffi` | `2.2.0` | `BSD-3-Clause` |
| `file` | `7.0.1` | `BSD-3-Clause` |
| `file_selector` | `1.1.0` | `BSD-3-Clause` |
| `file_selector_android` | `0.5.2+11` | `BSD-3-Clause` |
| `file_selector_ios` | `0.5.3+6` | `BSD-3-Clause` |
| `file_selector_linux` | `0.9.4+1` | `BSD-3-Clause` |
| `file_selector_macos` | `0.9.5+1` | `BSD-3-Clause` |
| `file_selector_platform_interface` | `2.7.0` | `BSD-3-Clause` |
| `file_selector_web` | `0.9.5` | `BSD-3-Clause` |
| `file_selector_windows` | `0.9.3+6` | `BSD-3-Clause` |
| `fixnum` | `1.1.1` | `BSD-3-Clause` |
| `flutter` | `0.0.0` | `BSD-3-Clause` |
| `flutter_lints` | `6.0.0` | `BSD-3-Clause` |
| `flutter_localizations` | `0.0.0` | `BSD-3-Clause` |
| `flutter_riverpod` | `3.5.0` | `MIT` |
| `flutter_rust_bridge` | `2.12.0` | `MIT` |
| `flutter_test` | `0.0.0` | `BSD-3-Clause` |
| `flutter_web_plugins` | `0.0.0` | `BSD-3-Clause` |
| `freezed` | `3.2.5` | `MIT` |
| `freezed_annotation` | `3.1.0` | `MIT` |
| `glob` | `2.2.0` | `BSD-3-Clause` |
| `go_router` | `18.2.0` | `BSD-3-Clause` |
| `graphs` | `2.3.2` | `BSD-3-Clause` |
| `hooks` | `2.0.2` | `BSD-3-Clause` |
| `http` | `1.7.0` | `BSD-3-Clause` |
| `http_multi_server` | `3.2.3` | `BSD-3-Clause` |
| `http_parser` | `4.1.3` | `BSD-3-Clause` |
| `intl` | `0.20.2` | `BSD-3-Clause` |
| `io` | `1.1.0` | `BSD-3-Clause` |
| `jni` | `1.2.1` | `BSD-3-Clause` |
| `jni_flutter` | `1.1.0` | `BSD-3-Clause` |
| `jni_util` | `1.0.0` | `BSD-3-Clause` |
| `json_annotation` | `4.12.0` | `BSD-3-Clause` |
| `leak_tracker` | `11.0.2` | `BSD-3-Clause` |
| `leak_tracker_flutter_testing` | `3.0.10` | `BSD-3-Clause` |
| `leak_tracker_testing` | `3.0.2` | `BSD-3-Clause` |
| `lints` | `6.1.0` | `BSD-3-Clause` |
| `listen` | `1.0.1` | `BSD-3-Clause` |
| `logging` | `1.3.0` | `BSD-3-Clause` |
| `matcher` | `0.12.19` | `BSD-3-Clause` |
| `material_color_utilities` | `0.13.0` | `Apache-2.0` |
| `material_ui` | `1.2.0` | `BSD-3-Clause` |
| `meta` | `1.18.0` | `BSD-3-Clause` |
| `mime` | `2.1.0` | `BSD-3-Clause` |
| `objective_c` | `9.5.0` | `BSD-3-Clause` |
| `package_config` | `2.2.0` | `BSD-3-Clause` |
| `path` | `1.9.1` | `BSD-3-Clause` |
| `path_provider` | `2.1.6` | `BSD-3-Clause` |
| `path_provider_android` | `2.3.1` | `BSD-3-Clause` |
| `path_provider_foundation` | `2.6.0` | `BSD-3-Clause` |
| `path_provider_linux` | `2.2.2` | `BSD-3-Clause` |
| `path_provider_platform_interface` | `2.1.3` | `BSD-3-Clause` |
| `path_provider_windows` | `2.3.0` | `BSD-3-Clause` |
| `platform` | `3.2.0` | `BSD-3-Clause` |
| `plugin_platform_interface` | `2.1.8` | `BSD-3-Clause` |
| `pool` | `1.5.3` | `BSD-3-Clause` |
| `pub_semver` | `2.2.1` | `BSD-3-Clause` |
| `pubspec_parse` | `1.7.0` | `BSD-3-Clause` |
| `record_use` | `0.6.0` | `BSD-3-Clause` |
| `riverpod` | `3.5.0` | `MIT` |
| `shelf` | `1.4.3` | `BSD-3-Clause` |
| `shelf_web_socket` | `3.0.0` | `BSD-3-Clause` |
| `sky_engine` | `0.0.0` | `MIT` |
| `source_gen` | `4.2.4` | `BSD-3-Clause` |
| `source_span` | `1.10.2` | `BSD-3-Clause` |
| `stack_trace` | `1.12.1` | `BSD-3-Clause` |
| `state_notifier` | `1.0.0` | `MIT` |
| `stream_channel` | `2.1.4` | `BSD-3-Clause` |
| `stream_transform` | `2.1.2` | `BSD-3-Clause` |
| `string_scanner` | `1.4.1` | `BSD-3-Clause` |
| `term_glyph` | `1.2.2` | `BSD-3-Clause` |
| `test_api` | `0.7.11` | `BSD-3-Clause` |
| `typed_data` | `1.4.0` | `BSD-3-Clause` |
| `uuid` | `4.7.0` | `MIT` |
| `vector_math` | `2.2.0` | `BSD-3-Clause` |
| `vm_service` | `15.4.0` | `BSD-3-Clause` |
| `watcher` | `1.2.1` | `BSD-3-Clause` |
| `web` | `1.1.1` | `BSD-3-Clause` |
| `web_socket` | `1.0.1` | `BSD-3-Clause` |
| `web_socket_channel` | `3.0.3` | `BSD-3-Clause` |
| `xdg_directories` | `1.1.0` | `BSD-3-Clause` |
| `yaml` | `3.1.4` | `MIT` |

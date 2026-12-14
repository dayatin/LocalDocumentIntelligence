# Development Environment & Workflows (`DEVELOPMENT.md`)

## 1. Toolchain Requirements

| Tool | Minimum Version | Verified Local Host State (Windows 11) |
|---|---|---|
| **Git** | 2.40+ | Installed (`2.55.0`) |
| **Rust / Cargo** | 1.85+ (stable) | Installed (`1.100.1`) |
| **Flutter / Dart** | Flutter 3.24+ / Dart 3.5+ | Installed at `C:\flutter\bin` (`Flutter 3.44.6` / `Dart 3.12.2`) — invoke `C:\flutter\bin\flutter.bat` if off-`PATH` |
| **CMake** | 3.22+ | Installed (`4.4.1`) |
| **Visual Studio C++ Build Tools (Windows)** | VS 2022 ("Desktop development with C++") | Optional locally (`stable-x86_64-pc-windows-gnu` compiles workspace; Windows MSVC desktop installer validated on `windows-latest` CI) |
| **Rust MSVC Target (Windows)** | `x86_64-pc-windows-msvc` | Optional locally (`rustup target add x86_64-pc-windows-msvc` for MSVC desktop builds) |
| **Android SDK / NDK** | API 34+, NDK r27+ | Optional locally (`ubuntu-24.04` CI builds standalone `.apk`/`.aab`) |
| **Python (Dev/Bench Only)** | 3.10+ | Installed (`3.11.9`) — never a production runtime dependency |
| **Cargo Quality Tools** | `cargo-deny`, `cargo-llvm-cov`, `flutter_rust_bridge_codegen` | `cargo-deny 0.20.2` installed locally; `cargo-llvm-cov` enforced on CI runners |

### Quick Local Onboarding (Stage 10 Verified Workflow)
```powershell
# 1. Fetch & SHA-256 verify pinned native binaries (PDFium + ONNX Runtime) into local targets
python scripts/fetch_native_deps.py --platform windows-x86_64

# 2. If Flutter is off-PATH on Windows, prepend C:\flutter\bin or invoke C:\flutter\bin\flutter.bat directly
$env:Path = "C:\flutter\bin;" + $env:Path
```

## 2. Standard Verification Commands

```powershell
# Rust formatting, linting, tests, FFI build, and offline license/network-isolation audit
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny --offline check --hide-inclusion-graph
cargo test --workspace
cargo build -p docintel-ffi

# Flutter static analysis and tests (from app/)
cd app
flutter analyze
flutter test --timeout 30s
cd ..

# Release-mode performance benchmarks, SBOM/notices, traceability & offline checks
cargo run --release -p docintel-bench --example stage8_profile
python scripts/generate_sbom.py --out-dir dist/sbom --check-policy --check-notices
python scripts/verify_requirements_traceability.py
python scripts/verify_platform_matrix.py
powershell -ExecutionPolicy Bypass -File scripts/verify_offline_isolation.ps1
```

## 3. Subphase Development Workflow

1. Confirm active subphase is approved in `PROJECT_STATUS.md` and read its acceptance criteria in `ROADMAP.md`.
2. Create a feature branch `subphase/<id>-<slug>` (or commit cleanly on `main` per project governance).
3. Activate relevant `.agents/skills/<name>/SKILL.md` runbooks.
4. Implement real, non-mocked code + comprehensive semantic tests.
5. Run `workflow-testing`, `workflow-security-review` (when touching deps/parsers/FFI), `workflow-code-review`, and `workflow-documentation`.
6. Present the 15-point Subphase Completion Report and **STOP** for user approval.

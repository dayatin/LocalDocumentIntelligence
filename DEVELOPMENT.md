# Development Environment & Workflows (`DEVELOPMENT.md`)

## 1. Toolchain Requirements

| Tool | Minimum Version | Verified Local Host State (Windows 11) |
|---|---|---|
| **Git** | 2.40+ | Installed (`2.55.0`) |
| **Rust / Cargo** | 1.85+ (stable) | Installed (`1.100.1`) |
| **Flutter / Dart** | Flutter 3.24+ / Dart 3.5+ | Installed at `C:\flutter\bin` (`Flutter 3.44.6` / `Dart 3.12.2`) — **add to `PATH`** |
| **CMake** | 3.22+ | Installed (`4.4.1`) |
| **Visual Studio C++ Build Tools (Windows)** | VS 2022 ("Desktop development with C++") | **Missing locally** — required before Stage 1.2 Windows desktop builds |
| **Rust MSVC Target (Windows)** | `x86_64-pc-windows-msvc` | **Missing locally** — install via `rustup target add x86_64-pc-windows-msvc` |
| **Android SDK / NDK** | API 34+, NDK r26+ | **Missing locally** — required for local Android builds (also built on CI) |
| **Python (Dev/Bench Only)** | 3.10+ | Installed (`3.11.9`) — never a production runtime dependency |
| **Cargo Quality Tools** | `cargo-deny`, `cargo-llvm-cov`, `flutter_rust_bridge_codegen` | Install in Stage 1 (`cargo install cargo-deny cargo-llvm-cov`) |

### Windows Host Setup Commands (Before Stage 1.2)
```powershell
# 1. Add Flutter to User PATH
[Environment]::SetEnvironmentVariable("Path", $env:Path + ";C:\flutter\bin", "User")

# 2. Add Rust MSVC target (after installing VS 2022 C++ Build Tools)
rustup target add x86_64-pc-windows-msvc
```

## 2. Standard Verification Commands (Stage 1+)

```powershell
# Rust formatting, linting, tests, and license/network-isolation audit
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check

# Flutter static analysis and tests (from app/)
flutter analyze
flutter test
```

## 3. Subphase Development Workflow

1. Confirm active subphase is approved in `PROJECT_STATUS.md` and read its acceptance criteria in `ROADMAP.md`.
2. Create a feature branch `subphase/<id>-<slug>` (or commit cleanly on `main` during Stage 0).
3. Activate relevant `.agents/skills/<name>/SKILL.md` runbooks.
4. Implement real, non-mocked code + comprehensive semantic tests.
5. Run `workflow-testing`, `workflow-security-review` (when touching deps/parsers/FFI), `workflow-code-review`, and `workflow-documentation`.
6. Present the 15-point Subphase Completion Report and **STOP** for user approval.

# Changelog (`CHANGELOG.md`)

> **APPEND-ONLY POLICY:** Never delete or overwrite historical entries in this file. Record corrections as dated additions.

---

## [Unreleased] — Stage 0: Project Audit and Engineering Foundation

### 2026-12-13
- **Subphase `0.1.1` (`APPROVED`):** Completed read-only inspection of `h:\localdocumentIntelligence`, Git state, local Windows toolchains (Flutter `3.44.6`, Rust `1.100.1`, CMake `4.4.1`, Python `3.11.9`, Node `v20.18.0`), and Antigravity customization capabilities.
- **Subphase `0.1.2` (`APPROVED`):** Formally documented greenfield baseline (0 legacy files/modules) and initialized `PROJECT_STATUS.md`.
- **Subphase `0.1.3` (`APPROVED`):** Completed 17-technology dependency, licensing, and security audit (`docs/audit/0.1.3-dependency-licensing-security-audit.md`), establishing Tier 1–3 license policy and 5-pillar zero-egress threat baseline.
- **Subphase `0.1.4` (`APPROVED`):** Produced Requirements Gap Analysis (`docs/audit/0.1.4-requirements-gap-analysis.md`) cataloging 87 traceable `REQ-*` IDs across 13 domains and local toolchain remediation tasks.
- **Subphase `0.2.1` (`APPROVED`):** Completed 5-platform feasibility assessment (`docs/architecture/0.2.1-platform-feasibility-assessment.md`) covering Android, iOS/iPadOS, Windows, Linux, and macOS ABIs, FFI linking, EPs, sandboxing, and GitHub Actions runner/signing constraints.
- **Subphase `0.2.2` (`APPROVED`):** Completed 8-subsystem technology selection (`docs/architecture/0.2.2-technology-selection.md`), defining `ADR-001`..`ADR-008` and empirical Stage 1–6 benchmark thresholds.
- **Subphase `0.2.3` (`APPROVED`):** Defined modular system architecture, zero-egress boundary, 11-crate Rust workspace DAG, Flutter feature structure, 5 core Rust traits, Document IR/provenance/error taxonomy, and SQLite schema (`docs/architecture/0.2.3-architecture-and-interfaces.md`).
- **Subphase `0.2.4` (`APPROVED`):** Established Tier A/B/C performance, memory, binary-size, EP, battery/thermal, and anti-DoS `ResourceLimits` budgets (`docs/architecture/0.2.4-performance-resource-budgets.md`).
- **Subphase `0.2.5` (`APPROVED`):** Published canonical 95-subphase Stage 0–10 roadmap with individual time/token budgets (`ROADMAP.md`).
- **Subphase `0.3.1` (`APPROVED`):** Created root Antigravity Global Engineering Contract (`AGENTS.md`) and workspace rules (`GEMINI.md`).
- **Subphase `0.3.2` (`APPROVED`):** Defined 14 specialized agent roles (`AGENT_GUIDE.md`) and 12 reusable domain skills under `.agents/skills/*/SKILL.md`.
- **Subphase `0.3.3` (`APPROVED`):** Created 3 contextual rules under `.agents/rules/` and 6 reusable workflow skills under `.agents/skills/workflow-*/SKILL.md`.
- **Subphase `0.3.4` (`APPROVED`):** Initialized local Git repository on `main`, created `.gitignore`, `.gitattributes`, and GitHub PR/issue/CODEOWNERS/branch-protection governance files (root commit `634f7b9`).
- **Subphase `0.3.5` (`VERIFIED`):** Completed the full 20-document governance and tracking suite (`README.md`, `REQUIREMENTS.md`, `ARCHITECTURE.md`, `PROJECT_TREE.md`, `DEVELOPMENT.md`, `CONTRIBUTING.md`, `SECURITY.md`, `PRIVACY.md`, `TESTING.md`, `PERFORMANCE.md`, `LICENSE.md`, `THIRD_PARTY_NOTICES.md`, `SBOM.md`, `TODO.md`, `CHANGELOG.md`, `DECISIONS.md`, `RELEASE.md`) and recorded `ADR-009` (`Apache-2.0`).

## [Unreleased] — Stage 1: Cross-Platform Application Foundation

### 2026-12-13
- **Stage 0 (`0.3.5`) `APPROVED`:** Formal Stage 0 exit approved by user; Stage 1 initiated.
- **Subphase `1.1.1` (`VERIFIED`):** Created root Rust Cargo workspace (`Cargo.toml`, `Cargo.lock`), `deny.toml` (Tier 1–3 license policy + compile-time network-crate isolation restricting HTTP clients strictly to `docintel-models`), and all 11 workspace crates (`crates/docintel-*`) strictly obeying the `0.2.3` dependency DAG. Verified `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings), `cargo test --workspace` (11/11 passed), and `cargo deny check` (all checks ok).
- **Subphase `1.1.2` (`VERIFIED`):** Generated 5-platform Flutter application under `app/` (`android`, `ios`, `windows`, `linux`, `macos`) with `flutter_riverpod 3.5.0` and `go_router 18.2.0`, created zero-inert-control Material 3 foundation shell (`app/lib/app.dart`, `app/lib/core/config/app_info.dart`), created `native_deps.lock.json` (schema v1 for PDFium & ONNX Runtime), and verified `flutter analyze`, `flutter test`, and Rust workspace regression tests. Completes Phase 1.1.
- **Subphase `1.2.1` (`VERIFIED`):** Implemented Material 3 design system (`app/lib/core/theme/{app_tokens,app_theme,theme_controller}.dart`) with semantic OCR/privacy colors, interactive Riverpod `ThemeMode` toggle, and `AdaptiveLayout` (`compact`/`medium`/`expanded`) breakpoints (`app/lib/core/layout/breakpoints.dart`). Verified `flutter analyze` (0 issues), `flutter test` (10/10 passed across mobile/tablet/desktop viewports), and Rust regression (`11/11` passed).
- **Subphase `1.2.2` (`VERIFIED`):** Implemented adaptive `StatefulShellRoute` navigation (`NavigationBar` on mobile, `NavigationRail` on tablet/desktop), 4 routes (`Library`, `Batch Queue`, `Models`, `Settings`), desktop keyboard shortcuts (`Ctrl+1..4`, `Ctrl+Shift+T`) with shell `FocusNode` retention across branch switches, and live `AppSettingsController` (`Offline Lock`) + `SegmentedButton<ThemeMode>` controls. Verified `flutter analyze` (0 issues), `flutter test` (14/14 passed), and Rust regression (`11/11` passed). Completes Phase 1.2.
- **Subphase `1.3.1` (`VERIFIED`):** Implemented canonical `docintel-types` domain models (`crates/docintel-types/src/{error,cancel,limits,geometry,ir,job}.rs`) with `serde` + `thiserror`, redacted `DocIntelError`, `Arc<AtomicBool>` `CancelToken`, Tier A/B/C `DeviceTier` & `ResourceLimits` (image/archive/PDF bomb & path-traversal guards), `NormalizedBBox`/`Confidence`/`Provenance`, `DocumentIr`, and `JobEvent`. Verified `cargo fmt` (0), `cargo clippy -D warnings` (0 warnings), `cargo test --workspace` (21/21 passed), `cargo deny check` (all ok), and Flutter regression (`14/14` passed).

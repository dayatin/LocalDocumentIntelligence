# Project Structure (`PROJECT_TREE.md`)

## Repository Layout (Stage 10 Production Baseline)

```text
h:\localdocumentIntelligence\
├── AGENTS.md                         # Global Engineering Contract (always-on Antigravity rule)
├── GEMINI.md                         # Antigravity workspace entry & multi-agent rules
├── AGENT_GUIDE.md                    # 14 specialized agent roles & coordination protocol
├── ARCHITECTURE.md                   # Canonical system architecture overview
├── CHANGELOG.md                      # Append-only chronological change history
├── CONTRIBUTING.md                   # Engineering contribution standards
├── DECISIONS.md                      # Architecture Decision Records (ADR-001..ADR-010)
├── DEVELOPMENT.md                    # Local dev environment setup & workflows
├── LICENSE.md                        # Apache License 2.0
├── PERFORMANCE.md                    # Device tiers, resource budgets & benchmark log
├── PRIVACY.md                        # Local processing & zero-egress guarantees
├── PROJECT_STATUS.md                 # Stage/phase/subphase status & evidence tracker
├── PROJECT_TREE.md                   # This file — directory & component responsibilities
├── README.md                         # Product overview & quick links
├── RELEASE.md                        # Standalone per-platform release & signing guide
├── REQUIREMENTS.md                   # 87 traceable REQ-* requirements & status matrix
├── ROADMAP.md                        # Refined 95-subphase Stage 0–10 roadmap & budgets
├── SBOM.md                           # Software Bill of Materials baseline & policy
├── SECURITY.md                       # Threat model, disclosure policy & security controls
├── TESTING.md                        # Test strategy, >=95% coverage & 10-category corpus
├── THIRD_PARTY_NOTICES.md            # Dependency, native binary & font license attribution
├── TODO.md                           # Append-only remaining tasks & known issues
├── Cargo.toml / Cargo.lock           # Rust workspace manifest & pinned lockfile
├── deny.toml                         # cargo-deny zero-egress, license & advisory rules
├── native_deps.lock.json             # SHA-256 pinned PDFium & ONNX Runtime artifacts
├── .gitignore                        # Excludes build outputs, weights, DBs & secrets
├── .gitattributes                    # Enforces LF line endings across platforms
├── .agents/
│   ├── rules/                        # 3 contextual rules (privacy, rust-safety, flutter-ui)
│   └── skills/                       # 18 skills (12 domain skills + 6 reusable workflows)
├── .github/
│   ├── BRANCH_PROTECTION.md          # Recommended main branch rules & commit conventions
│   ├── CODEOWNERS                    # Ownership for security/governance paths
│   ├── PULL_REQUEST_TEMPLATE.md      # Subphase, verification & privacy PR checklist
│   ├── ISSUE_TEMPLATE/               # Bug report, feature request & security config
│   └── workflows/                    # ci.yml, build-platforms.yml, release.yml (SHA-pinned)
├── crates/
│   ├── docintel-types/               # Shared IR, geometry, ResourceLimits, errors, CancelToken
│   ├── docintel-storage/             # SQLite + FTS5 + AES-256-GCM vault + blob store
│   ├── docintel-pdf/                 # PDFium + lopdf/pdf-writer
│   ├── docintel-image/               # Pure-Rust restoration pipeline
│   ├── docintel-ai/                  # ONNX Runtime + hardware EPs + local AI extensions
│   ├── docintel-ocr/                 # PaddleOCR ONNX + optional Tesseract + layout/tables/math
│   ├── docintel-reconstruct/         # Document IR -> DOCX/PDF + diff validator
│   ├── docintel-models/              # Isolated opt-in HTTPS / offline model registry
│   ├── docintel-core/                # Bounded scheduler, pipelines, checkpointing, logs
│   ├── docintel-ffi/                 # flutter_rust_bridge v2 API surface
│   └── docintel-bench/               # criterion & release profile/EP/stress benchmarks
├── app/                              # Flutter 5-platform app (android, ios, windows, linux, macos)
├── docs/
│   ├── audit/                        # 0.1.3 license/security audit, 0.1.4 gap analysis
│   └── architecture/                 # 0.2.1 feasibility, 0.2.2 selection, 0.2.3 arch, 0.2.4 budgets
├── scripts/                          # 10 automation scripts (SBOM, fetch_native_deps, CI/release verification)
└── tests/corpus/                     # 10-category representative synthetic test corpus & manifest
```

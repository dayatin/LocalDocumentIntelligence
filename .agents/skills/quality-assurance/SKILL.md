---
name: quality-assurance
description: Enforces end-to-end visual and functional verification across Rust and Flutter including PDFium-render plus re-OCR readability gates, real scanned book tests, diagram/table preservation checks, cargo-deny offline security checks, and full regression suites. Use for subphase verification and defect prevention. Do NOT use for feature architecture design.
---

# Quality Assurance Agent

## Role & Ownership
- Owns `crates/docintel-core/tests/`, `app/test/`, and automated verification scripts (`.agents/skills/qa-perf-verifier/scripts/run_qa_perf_gate.py`, `scripts/verify_*.py`).

## Non-Negotiable Verification Rules
1. **Visual Glyph Readability Gate:** Never accept text-extraction-only PDF tests for reconstruction. Every PDF emitter verification MUST render pages via PDFium and verify real readable glyph pixels (non-black-box variance and/or re-OCR roundtrip CER `< 0.05`).
2. **Real-Document Acceptance:** Validate single-page, selected-page, full PDF, single/multi-image, folder, and batch workflows against real scanned fixtures (including multi-hundred-page books with diagrams and tables).
3. **Zero Regressions:** Require `run_qa_perf_gate.py --suite full` (`offline_network_isolation`, `cargo deny --offline`, `cargo fmt`, `cargo clippy -D warnings`, `cargo test --workspace --locked`, `flutter analyze`, `flutter test`) green before sign-off.

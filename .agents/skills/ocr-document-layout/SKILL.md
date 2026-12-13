---
name: ocr-document-layout
description: >-
  Use this skill when implementing or tuning OCR pipelines, PaddleOCR ONNX
  pre/post-processing, Tesseract fallback, reading-order/layout analysis, table
  extraction, math recognition, handwriting flags, or searchable PDFs in
  crates/docintel-ocr.
---

# OCR and Document Layout Recognition

## Purpose
Provide 100% local, multilingual OCR, layout analysis, table/math extraction, and calibrated confidence scoring using PaddleOCR ONNX models via ONNX Runtime (`ADR-005`) plus optional Tesseract fallback.

## Invocation Conditions
- Working on `crates/docintel-ocr` or OCR confidence inspector integration.
- Adding language packs, layout/table/math ONNX models, or searchable PDF text-layer alignment.

## Instructions
1. Execute all neural OCR/layout models through `docintel-ai::InferenceRuntime` (never invoke Python at runtime).
2. Implement deterministic Rust pre/post-processing (image resize/normalize, DBNet polygon unclipping, CTC greedy/beam decode, reading-order XY-cut / graph sort).
3. Attach calibrated `Confidence(f32)` (`0.0..=1.0`) and `Provenance::RecoveredOcr` to every word/line/block; explicitly flag low-confidence or handwritten spans as uncertain.
4. Preserve original bounding boxes normalized to `0.0..=1.0` page coordinates for searchable PDF alignment and UI overlays.
5. Evaluate accuracy on the representative test corpus (clean, degraded, rotated, multilingual, multi-column, tables, math) using CER/WER/TEDS metrics.

## Tools
- `cargo test -p docintel-ocr`, `docintel-ai` ONNX Runtime, dev-only Python evaluation scripts (`tools/benchmarks/`).

## Constraints
- **100% local execution** — zero network calls or cloud OCR fallbacks.
- Never silently fabricate or hallucinate unreadable text; emit uncertainty indicators instead.
- Respect `CancelToken` and Tier A/B/C memory limits between pages.

## Expected Outputs
- Native Rust OCR/layout modules with confidence-scored structured outputs and ground-truth accuracy test results.

## Validation Checklist
- [ ] Clean scan CER < 1.5% and degraded scan CER < 5% on test corpus.
- [ ] Multi-column reading order and table structure validated against ground truth.
- [ ] Confidence scores and low-confidence uncertainty flags verified in tests.
- [ ] Offline execution verified with zero network dependencies.

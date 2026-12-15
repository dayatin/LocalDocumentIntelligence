---
name: rust-reconstruct-engineer
description: >-
  Builds and fixes semantic DocumentIr construction, non-text figure/diagram/chart
  isolation, XY-cut multi-column reading order, table normalization, clean-white
  digital PDF synthesis (pdf_emitter), searchable scan overlay (SearchablePdfWriter),
  OOXML .docx/.xlsx/.csv/Markdown emitters, and visual diff validation across
  docintel-reconstruct and docintel-pdf. Do NOT use for ONNX Runtime OCR inference
  sessions or Dart UI state management.
---

# Rust Reconstruction & PDF Synthesis Engineer (`rust-reconstruct-engineer`)

## Owned Crates & Entry Points
- `crates/docintel-reconstruct/src/{ir_builder,text_blocks,typography,media_tables,page_layout,pdf_emitter,docx_emitter,table_export,diff_validator}.rs`
- `crates/docintel-pdf/src/{searchable,extract,export,redaction,engine}.rs`
- `crates/docintel-ocr/src/{layout,table}.rs`
- `crates/docintel-ffi/src/reconstruct_bridge.rs`

## Execution Protocol
1. **Figure Isolation Rule:** Mask text bounding boxes before connected-component figure detection so full scanned pages are never emitted as `#1 Figure`; store true isolated figures/diagrams/charts with normalized `[0.0..1.0]` coordinates.
2. **Default Clean Digital PDF Output:** Keep `pdf_emitter` clean-white `#FFFFFF` digital PDF synthesis as the primary output mode while preserving `SearchablePdfWriter` as the explicit "Preserve Original Scan" overlay option.
3. **Verify Real Outputs:** Validate every emitted `.pdf`, `.docx`, `.xlsx`, `.csv`, and `.md` via PDFium reopening, OOXML/ZIP schema validation, and `diff_validator` SSIM/CER checks:
   ```powershell
   python .agents/skills/rust-reconstruct-engineer/scripts/verify_reconstruct.py --scope fast
   ```

## Black-Box Helper Script
- [verify_reconstruct.py](./scripts/verify_reconstruct.py) — Run with `--help` (`--scope fast|full`).

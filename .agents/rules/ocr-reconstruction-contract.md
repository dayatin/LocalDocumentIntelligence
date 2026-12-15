---
trigger: model_decision
description: Contract for OCR preprocessing order, non-text figure/diagram masking, and clean-white digital reconstruction (pdf_emitter) vs original-scan overlay (SearchablePdfWriter).
---

# OCR, Restoration & Digital Reconstruction Contract

Activate this rule when modifying `docintel-image`, `docintel-ocr`, `docintel-reconstruct`, `docintel-pdf` searchable/emitter modules, or `docintel-core` OCR/reconstruction services.

1. **Deterministic Restoration Order (`docintel-image`):** Apply pre-OCR restoration in strict order:
   1. Coarse orientation (`0°/90°/180°/270°`) + `cls_session` line angle check (`180°`).
   2. Fine projection-profile deskew (`geometry.rs`).
   3. Auto page-border crop, dark-margin/book-gutter removal, and perspective rectification (`crop.rs` + `geometry.rs`) with safe fallback for clean digital pages.
   4. Separable van Herk shadow/illumination normalization (`illumination.rs`).
   5. White-balance + adaptive Sauvola `#FFFFFF` background synthesis (`enhance.rs`) **guarded by the color-photo/diagram protection mask** (`ocr_preprocess.rs`) so embedded photos and charts retain full color.
2. **True Visual Element Isolation (`ir_builder.rs` + `media_tables.rs`):**
   - Full-page scans MUST NEVER be emitted as a single `#1 Figure` block.
   - Mask recognized text bounding boxes first, then isolate genuine non-text figures, diagrams, charts, stamps, and tables with accurate normalized `[0.0..1.0]` coordinates in `DocumentIr`.
3. **Default Output = Clean Digital Reconstructed PDF (`pdf_emitter.rs`):**
   - `PdfOcrService`, `ImageOcrService`, `OCR & Convert`, and `DocumentViewerScreen` default to synthesizing a clean `#FFFFFF` digital reconstructed PDF (reflowed headings/lists/paragraphs, structured tables, isolated restored figures/diagrams, embedded `OFL-1.1` fonts).
   - Keep `SearchablePdfWriter` (raster + hidden `3 Tr` text layer) explicitly available under the **"Preserve Original Scan"** mode/option.
4. **No Mock-Only Verification:** Verify every change with real scanned PDF/image fixtures checking non-empty text accuracy, background luminance near `#FFFFFF`, separated figure bounds, and PDFium/OOXML reopen validity.

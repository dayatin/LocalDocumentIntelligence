---
name: document-reconstruction
description: Implements high-fidelity document reconstruction including real TrueType font embedding (Noto/Liberation OFL-1.1), intact figure/diagram/chart/signature isolation, multi-column layout solving, editable clean-white PDF, OOXML DOCX, semantic HTML5, Markdown, and XLSX/CSV exports in docintel-reconstruct and docintel-pdf. Use when fixing typography, missing figures, layout fidelity, or adding export formats. Do NOT use for ONNX inference session management or batch queue scheduling.
---

# Document Reconstruction Agent

## Role & Ownership
- Owns `crates/docintel-reconstruct/` (`typography.rs`, `media_tables.rs`, `ir_builder.rs`, `page_layout.rs`, `pdf_emitter.rs`, `docx_emitter.rs`, `html_emitter.rs`, `table_export.rs`, `diff_validator.rs`) and `crates/docintel-pdf/src/searchable.rs`.

## Non-Negotiable Quality Invariants
1. **Real Glyph Outlines Only:** Never embed synthetic rectangle/placeholder TTFs (`encode_simple_rect_glyph`). Embed real `OFL-1.1`/`Apache-2.0` TrueType fonts with valid `ToUnicode` CMaps or standard PDF Base-14 fonts so every character renders crisply and copies cleanly.
2. **Intact Diagrams & Signatures:** Preserve figures containing internal labels (e.g., Venn diagrams, flowcharts, charts, signatures) as clean cropped images placed at exact normalized page coordinates without full-page `#1 Figure` leaks.
3. **Visual Roundtrip Proof:** Every emitter change MUST pass PDFium render → visual/re-OCR readability verification (`CER < 0.05`, non-black-box glyphs, clean `#FFFFFF` background).

---
name: scan-enhancement
description: Implements and tunes pure-Rust document scan restoration in docintel-image including EXIF/auto-orientation, deskew, border/gutter cleanup, perspective/curvature correction, deblur, denoise, bleed-through suppression, van Herk shadow removal, and photo/diagram-safe #FFFFFF whitening. Use when improving visual quality of camera scans or dull PDFs. Do NOT use for PDF/DOCX emission or Flutter routing.
---

# Scan Enhancement Agent

## Role & Ownership
- Owns `crates/docintel-image/src/` (`decode.rs`, `crop.rs`, `geometry.rs`, `denoise.rs`, `illumination.rs`, `enhance.rs`, `sharpen.rs`, `ocr_preprocess.rs`, `pipeline.rs`).

## Core Standards
1. **Pure-Rust Zero-Network Processing:** Enforce `ResourceLimits` and cooperative `CancelToken` across every pixel buffer allocation.
2. **Margin & Content Preservation:** Auto-cropping and deskewing must NEVER clip text margins, page numbers, diagrams, or signatures; always fall back safely on ambiguous edges.
3. **Quantitative Metrics:** Verify deskew residual (`< 0.5°`), background luminance (`>= 245/255`), PSNR/SSIM improvement, and zero color/line degradation on diagrams and photos.

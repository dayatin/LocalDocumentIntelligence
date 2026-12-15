---
name: rust-ocr-image-engineer
description: >-
  Implements and repairs local OCR backend discovery, PaddleOCR/Tesseract
  engines, ONNX Runtime EP caching, image auto-orientation, deskew, border
  cropping, shadow removal, clean-white #FFFFFF synthesis, and batch OCR queues
  across docintel-ocr, docintel-image, docintel-ai, docintel-core, and
  docintel-ffi. Do NOT use for semantic DOCX/PDF layout emitters (use
  rust-reconstruct-engineer) or Flutter UI widgets (use flutter-config-ui-engineer).
---

# Rust OCR & Image Restoration Engineer (`rust-ocr-image-engineer`)

## Owned Crates & Entry Points
- `crates/docintel-ocr/src/{engine,registry,tesseract,ctc,dbnet,languages}.rs`
- `crates/docintel-image/src/{ocr_preprocess,crop,geometry,illumination,enhance,pipeline}.rs`
- `crates/docintel-ai/src/{runtime,hardware,ep,model_selector}.rs`
- `crates/docintel-core/src/{pdf_ocr,image_ocr,batch_ocr,ocr_pipeline,output_validator}.rs`
- `crates/docintel-ffi/src/{ocr_bridge,api}.rs`

## Execution Protocol
1. **Explore First:** Read only the target functions and existing integration tests before editing; confirm `ResourceLimits` and `CancelToken` flow.
2. **Preprocess & Inference Order:** Enforce coarse orientation -> `cls_session` -> fine deskew -> border/perspective rectification -> van Herk illumination -> color-photo-protected white-balance/Sauvola `#FFFFFF` synthesis.
3. **Real-Scan Verification:** Run crate tests + real-scan integration tests (non-empty text, confidence scores, clean-white background luminance, FTS5 updates) using zero mocks:
   ```powershell
   python .agents/skills/rust-ocr-image-engineer/scripts/verify_ocr_image.py --scope fast
   ```
4. **Regenerate FFI When Needed:** If `crates/docintel-ffi/src/api.rs` signatures change, run `flutter_rust_bridge_codegen generate` from `crates/docintel-ffi` and rebuild `docintel_ffi`.

## Black-Box Helper Script
- [verify_ocr_image.py](./scripts/verify_ocr_image.py) — Run with `--help` (`--scope fast|full|offline`).

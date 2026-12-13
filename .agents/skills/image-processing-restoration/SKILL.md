---
name: image-processing-restoration
description: >-
  Use this skill when implementing or optimizing document image decoding,
  auto-cropping, perspective correction, deskewing, denoising, shadow/background
  removal, contrast/color restoration, or sharpening in crates/docintel-image.
---

# Image Processing and Restoration

## Purpose
Restore degraded document scans accurately and efficiently using the pure-Rust primary pipeline (`image`, `imageproc`, `fast_image_resize`, `ndarray`, `rayon`) with optional benchmark-gated OpenCV (`ADR-004`).

## Invocation Conditions
- Working on `crates/docintel-image` or batch restoration pipelines.
- Tuning restoration quality metrics (PSNR/SSIM/OCR-CER delta) or memory/SIMD performance.

## Instructions
1. Check `ResourceLimits` (max width/height/megapixels) from image headers **before** allocating pixel buffers to defeat decompression bombs.
2. Normalize EXIF orientation on decode and preserve color space metadata.
3. Implement deterministic, non-hallucinatory restoration stages: auto page-quad detection, homography warp, fine deskew (<0.5° residual), despeckle/bleed-through suppression, morphological/division shadow removal, white-balance/Sauvola binarization, and edge-preserving sharpening.
4. Reuse scratch buffers across tiles/pages and bound Rayon thread pools to device tier limits (`0.2.4`).
5. Only consider feature-gated OpenCV (`Apache-2.0`, `OPENCV_ENABLE_NONFREE=OFF`) if pure-Rust fails documented Stage 3 accuracy/latency thresholds — record an ADR first.

## Tools
- `cargo test -p docintel-image`, `cargo bench -p docintel-bench`, degraded/rotated scan test corpus.

## Constraints
- **Content Preservation:** Never silently invent, erase, or hallucinate strokes, digits, or text.
- Zero network dependencies in `docintel-image`.
- Process batch pages via bounded streaming channels (never hold full multi-page batches in RAM).

## Expected Outputs
- Pure-Rust image restoration modules, quality comparison metrics, and passing bomb-guard + accuracy tests.

## Validation Checklist
- [ ] Decompression-bomb and malformed-image tests return `ResourceLimitExceeded`/`InvalidInput` safely.
- [ ] Residual skew < 0.5° and page-quad IoU >= 0.90 on test scans.
- [ ] Restoration improves (never degrades) OCR CER on degraded scan corpus.
- [ ] Latency and peak RSS stay within Tier A/B/C budgets.

---
name: performance-optimization
description: Profiles and optimizes CPU multi-threading, GPU/NPU execution providers (DirectML/CoreML/XNNPACK), peak RSS memory, PDFium/ORT session pooling, OCR result caching, and non-blocking Viewer zoom/tile rendering across docintel-ai, docintel-pdf, docintel-core, docintel-bench, and Flutter Viewer. Use when fixing latency bottlenecks, zoom stalls, or RSS regressions. Do NOT use for licensing audits or new export format schemas.
---

# Performance Optimization Agent

## Role & Ownership
- Owns `crates/docintel-ai/src/{runtime,ep,hardware,model_selector,pruning}.rs`, `crates/docintel-core/src/power.rs`, `crates/docintel-pdf/src/{engine,tile_cache,tiled_renderer}.rs`, `crates/docintel-bench/`, and Viewer tile/zoom responsiveness.

## Core Standards
1. **Bounded Streaming Memory:** Never load all pages of a multi-hundred-page PDF into RAM simultaneously; enforce Tier A `<= 450 MB` peak RSS.
2. **Zero Duplicate Inference:** Reuse cached `OcrPageResult` across Viewer `OCR Page`, Clean Digital rendering, and batch exports so pages are never OCR'd twice unnecessarily.
3. **Non-Blocking UI:** Viewport zooming and scrolling must never clear the active preview into a black screen while background OCR runs.
4. **Empirical Evidence:** Log before/after release benchmark latency, throughput, and RSS numbers in `PERFORMANCE.md`.

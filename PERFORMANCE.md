# Performance Benchmarks & Resource Budgets (`PERFORMANCE.md`)

**Canonical Budgets:** [docs/architecture/0.2.4-performance-resource-budgets.md](docs/architecture/0.2.4-performance-resource-budgets.md)

## 1. Target Device Tiers & Budgets

| Metric | Tier A (Low Mobile, 3–4 GB) | Tier B (Std Mobile/Laptop, 8 GB) | Tier C (Desktop, 16+ GB) |
|---|---|---|---|
| **Peak App RSS** | <= 450 MB | <= 900 MB (mobile) / <= 1.5 GB (laptop) | <= 3.0 GB |
| **Tile / Bitmap Cache** | <= 96 MB | <= 256 MB | <= 512 MB |
| **Max Page Workers** | `1` | `min(2, cores/2)` | `min(6, cores - 2)` |
| **Default Model Tier** | `tiny` (INT8) | `standard` (FP16/INT8) | `accurate` (FP32/FP16) |
| **PDF Render (A4 @ 300 DPI)** | <= 350 ms | <= 200 ms | <= 80 ms |
| **Image Restoration (12 MP)** | <= 900 ms | <= 550 ms | <= 250 ms |
| **OCR Page (A4, det + rec)** | <= 1,800 ms | <= 1,000 ms | <= 400 ms |
| **DOCX / PDF Export (20 pages)** | <= 4,000 ms | <= 2,500 ms | <= 1,500 ms |
| **Task Cancellation** | <= 150 ms | <= 100 ms | <= 50 ms |
| **Base Installer Size** | <= 60 MB / ABI | <= 60 MB / ABI | <= 60 MB / ABI |

## 2. Empirical Benchmark Log (Populated in Stages 1–8)

> **Discipline Rule:** No benchmark numbers are fabricated prior to running real code. All entries below must cite commit SHA, hardware/OS, command, and observed before/after numbers.

| Date | Stage/Subphase | Commit | Hardware / OS | Benchmark | Before | After | Budget Status |
|---|---|---|---|---|---|---|---|
| 2026-12-13 | `0.3.5` | Stage 0 | Windows 11 x64 | Baseline initialized | N/A | N/A | Pending Stage 1.3 `docintel-bench` |
| 2026-12-13 | `2.1.2` | `2.1.2` HEAD | Windows 11 x64 (debug build, PDFium `chromium/8206`) | `tiled_render_latency_150_and_300_dpi_meets_tier_budgets` (`sample_3page.pdf` A4, 512px tiles) | N/A (new tiled engine) | `150 DPI` (`12` tiles): `16.91 ms`; `300 DPI` (`35` tiles): `48.16 ms`; cache resident: `34,785,328` B | **PASS** (150ms/350ms Tier A & 40ms/80ms Tier C latency; < 96 MB Tier A cache cap) |
| 2026-12-14 | `3.7.1` | `3.7.1` HEAD | Windows 11 x64 (`--release`, single-thread CPU) | `docintel-bench/examples/stage3_bench` (`4000x3000` RGB = `12.0 MP` full frame & `2000x1500 -> 4000x3000` Lanczos-3 upscale) | N/A (`ADR-004` OpenCV vs pure-Rust gate) | `sharpen_ms = 121.81 ms`; `lanczos3_upscale_ms = 193.90 ms`; `tone_color_ms = 169.35 ms`; `sauvola_ms = 320.74 ms`; `illumination_ms = 743.69 ms` | **PASS (`ADR-004` OpenCV Gate NOT Triggered)** — `3.7.1` (`sharpen`, `Lanczos3`) & `tone_color` beat Tier C (`<= 250 ms` @ 12 MP) single-threaded; `sauvola` meets Tier B (`<= 550 ms`); `illumination` meets Tier A (`<= 900 ms`, candidate for Stage 8 `rayon`/downsampled envelope tuning) |

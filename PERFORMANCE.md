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

## 2. Empirical Benchmark Log (Stages 1–10)

> **Discipline Rule:** No benchmark numbers are fabricated prior to running real code. All entries below must cite commit SHA, hardware/OS, command, and observed before/after numbers.

| Date | Stage/Subphase | Commit | Hardware / OS | Benchmark | Before | After | Budget Status |
|---|---|---|---|---|---|---|---|
| 2026-12-13 | `0.3.5` | Stage 0 | Windows 11 x64 | Baseline initialized | N/A | N/A | Pending Stage 1.3 `docintel-bench` |
| 2026-12-13 | `2.1.2` | `2.1.2` HEAD | Windows 11 x64 (debug build, PDFium `chromium/8206`) | `tiled_render_latency_150_and_300_dpi_meets_tier_budgets` (`sample_3page.pdf` A4, 512px tiles) | N/A (new tiled engine) | `150 DPI` (`12` tiles): `16.91 ms`; `300 DPI` (`35` tiles): `48.16 ms`; cache resident: `34,785,328` B | **PASS** (150ms/350ms Tier A & 40ms/80ms Tier C latency; < 96 MB Tier A cache cap) |
| 2026-12-14 | `3.7.1` | `3.7.1` HEAD | Windows 11 x64 (`--release`, single-thread CPU) | `docintel-bench/examples/stage3_bench` (`4000x3000` RGB = `12.0 MP` full frame & `2000x1500 -> 4000x3000` Lanczos-3 upscale) | N/A (`ADR-004` OpenCV vs pure-Rust gate) | `sharpen_ms = 121.81 ms`; `lanczos3_upscale_ms = 193.90 ms`; `tone_color_ms = 169.35 ms`; `sauvola_ms = 320.74 ms`; `illumination_ms = 743.69 ms` | **PASS (`ADR-004` OpenCV Gate NOT Triggered)** — `3.7.1` (`sharpen`, `Lanczos3`) & `tone_color` beat Tier C (`<= 250 ms` @ 12 MP) single-threaded; `sauvola` meets Tier B (`<= 550 ms`); `illumination` meets Tier A (`<= 900 ms`, candidate for Stage 8 `rayon`/downsampled envelope tuning) |
| 2026-12-14 | `8.1.1` | `8.1.1` HEAD | Windows 11 x64 (`--release`, single-thread CPU) | `docintel-bench/examples/stage8_profile` (`12.0 MP` `4000x3000` uneven illumination normalization: van Herk 1D + 64-col transpose strip + rolling `col_sum` + LUT + `[u64; 256]` histogram stats) | `788.02 ms` (`peak RSS 52.64 MB`, `+36..60 MB` scratch allocations) | `293.80 ms` (`-62.7%` latency, **2.68x speedup**; `peak RSS 52.27 MB`) | **PASS** (promoted from Tier A only into **Tier B `<= 550 ms`**, peak RSS `11.6%` of `450 MB` Tier A cap) |
| 2026-12-14 | `8.1.1` | `8.1.1` HEAD | Windows 11 x64 (`cargo bench -p docintel-bench`) | Criterion `stage3_image/illumination_correction/1600x1200` (`1.92 MP`) | `91.71 ms` (`[90.43..93.58 ms]`) | `40.83 ms` (`[39.64..42.29 ms]`, `-56.09%`, `p = 0.00 < 0.05`) | **PASS** (well below Tier C `250 ms`) |
| 2026-12-14 | `8.1.1` | `8.1.1` HEAD | Windows 11 x64 (`--release` / `criterion`) | End-to-end Stage 2/3/5 profile (`stage8_profile` & `core_benchmarks`): 150/300 DPI PDF, Stage 3 (`tone_color`, `sauvola`, `sharpen`, `Lanczos3` @ `12 MP`), 20-page DOCX & PDF emit | Baseline captured | PDF `150 DPI`: `13.83 ms` (`criterion` `6.47 ms`), `300 DPI`: `42.97 ms` (`criterion` `24.59 ms`); `tone_color`: `185.89 ms`; `sauvola`: `322.92 ms` (`criterion` `50.34 ms`); `sharpen`: `120.56 ms`; `Lanczos3`: `187.48 ms`; `DOCX 20p`: `2.50 ms` (`criterion` `414.70 µs`); `PDF 20p`: `0.91 ms` (`criterion` `638.94 µs`); Peak RSS: **`52.27 MB`** | **PASS** (`52.27 MB << 450 MB` Tier A RSS; Stage 2 & Stage 5 exceed Tier C budgets) |
| 2026-12-14 | `8.2.1` | `14adda6` | Windows 11 x64 (`--release` & `criterion`, `onnxruntime.dll 1.23.2` CPU + EP router) | `docintel-bench/examples/stage8_ep_bench` & `stage6_ort_ep` (`1x16x64x64` CNN+MLP ONNX opset-17 workload): ORT `Level0` unoptimized vs `Level3` + memory pattern + weight prepacking + `Identity`/fused nodes + ORT op pruning | `2.105 ms` (`Level0`, 12 nodes, unpruned 219-op catalog) | `0.700 ms` (`criterion` `807.32 µs`), **`3.01x` speedup (`-66.7%`)**; `12 -> 8` nodes (`-4` eliminated); `12 / 219` ops kept (**`94.5%` pruned**, `~52.0%` est. mobile binary reduction); `max_abs_diff = 2.33e-9`; RSS **`29.07 MB`** | **PASS** (3.01x speedup, `~52.0%` est. binary reduction via `required_operators` config, zero accuracy drift) |
| 2026-12-14 | `8.4.1` | `8.4.1` HEAD | Windows 11 x64 (`--release`) | `docintel-bench/examples/stage8_stress_bench` (`120` pages >= 100): `BoundedJobScheduler` SQLite checkpoints + Tier A `run_batch_restoration` (`120` PNG scans `800x600`) + Stage 5 `120p` PDF/DOCX + PDFium 150 DPI tiled render (`TileCache` `2 MiB` eviction stress) | `start RSS 4.34 MB` (`Tier A budget <= 450 MB`) | `120/120` restored (`9901.32 ms`), Stage 5 `120p`: `2.98 ms`, PDFium `120p`: `1272.24 ms` (`TileCache peak 1,523,648 B`, **`1,436` LRU evictions**), OS RSS: **`18.64 MB` peak / `16.54 MB` end** | **PASS** (zero OOM across 120 pages, **`4.1%`** of Tier A `450 MB` cap, bounded cache eviction verified) |
| 2026-12-14 | `10.6.1` | `e38e3a2` | Windows 11 x64 (`--release`) | Stage 10 Final Performance & Reliability Sign-Off (`stage8_profile`, `stage8_ep_bench`, `stage8_stress_bench`, `crash_recovery_audit`) | Stage 8 baselines (`52.27 MB`, `2.322 ms` Level0, `120p` stress) | `stage8_profile`: RSS **`51.86 MB`** peak, `300 DPI` **`46.37 ms`**, `12 MP` tone/sharpen/Lanczos3 `199.81`/`117.05`/`192.48 ms` (Tier C), illum/sauvola `312.38`/`332.02 ms` (Tier B), DOCX/PDF 20p `1.85`/`0.75 ms`; `stage8_ep_bench`: Level3 **`0.781 ms` (`2.97x` speedup)**, `94.5%` pruned, `max_abs_diff 2.33e-9`, RSS `28.27 MB`; `stage8_stress_bench` (`120p`): RSS **`15.49 MB` peak** (`1,436` LRU evictions); `crash_recovery_audit` **`2/2`** | **PASS** — All Stage 10 Tier A/B/C RSS, latency, ORT speedup & crash-recovery budgets satisfied |
| 2026-12-14 | `v2-1.2.1` | `v2-1.2.1` HEAD | Windows 11 x64 (`--release`) | `docintel-bench/examples/v2_large_pdf_bench` (`351`-page PDF: import read + validate + single-pass text extract + `BlobStore` + 20p 96 DPI render + 10p inspect) | Import+351p extract: `658.89 ms`; Render 20p: `72.26 ms`; Inspect 10p: `17.18 ms`; RSS end: `12.92 MB` (`O(N)` re-opens + double `fs::read`/`lopdf` parse) | Import+351p extract: **`21.22 ms` (`31.05x` speedup)**; Render 20p: **`53.42 ms`**; Inspect 10p: **`0.76 ms` (`22.6x` speedup)**; **`open_calls = 1, pool_hits = 41`**; RSS end: **`12.74 MB`** | **PASS** — Single PDFium open (`1` vs `O(N)`), zero double `fs::read`/`lopdf` parse, dynamic Tier A/B/C `TileCache` (`96/256/512 MiB`) & desktop page cap (`5,000`) verified |
| 2026-12-14 | `v2-7.1.1` | `v2-7.1.1` GA (`1.0.0`) | Windows 11 x64 (`--release`) | `v2_large_pdf_bench` (`351p`), `stage8_ep_bench` (ORT `Level3`), `stage8_stress_bench` (`120p` concurrent), `stage8_profile` (`12.0 MP` + `20p` DOCX/PDF) | `v2-1.2.1` & Stage 10 baselines (`12.74 MB` / `51.86 MB`) | `v2_large_pdf_bench`: **`80.86 ms`** import+351p extract, `63.13 ms` 20p render, **`0.89 ms`** 10p inspect, **`open_calls=1, pool_hits=41`**, RSS `7.65->12.94 MB`; `stage8_ep_bench`: Level0 `2.655` -> Level3 **`0.902 ms` (`2.94x`, Auto `0.893 ms` / `2.97x`)**, `94.5%` pruned, `max_abs_diff 2.33e-9`, RSS `28.27 MB`; `stage8_stress_bench` (`120p`): **`15.79 MB` peak RSS** (`3.57 -> 15.38 MB`, `1,436` LRU evictions); `stage8_profile`: peak RSS **`53.02 MB`**, 150/300 DPI `5.98`/`24.02 ms`, `12 MP` tone/sharpen/Lanczos3 `181.38`/`149.87`/`197.75 ms` (Tier C), illum/sauvola `317.65`/`351.03 ms` (Tier B), DOCX/PDF 20p **`1.75`/`0.72 ms`** | **PASS** — All `1.0.0` GA Tier A (`<= 450 MB` RSS), Tier B, and Tier C latency/memory/pool budgets verified post `v2` hardening |
| 2026-12-14 | `v1.1-4.1.1` | `v1.1-4.1.1` GA (`1.1.0`) | Windows 11 x64 (`--release`) | `v2_large_pdf_bench` (`351p`), `stage8_ep_bench` (ORT `Level3`), `stage8_stress_bench` (`120p` concurrent), `stage8_profile` (`12.0 MP` + `20p` DOCX/PDF) | `1.0.0` GA baselines (`80.86 ms` / `53.02 MB` / `0.902 ms` ORT `Level3`) | `v2_large_pdf_bench`: **`22.58 ms`** import+351p extract, `56.65 ms` 20p render, **`1.15 ms`** 10p inspect, **`open_calls=1, pool_hits=41`**, RSS `7.68->12.85 MB`; `stage8_ep_bench`: Level0 `2.335` -> Level3 **`0.746 ms` (`3.13x`, Auto `0.740 ms` / `3.16x`)**, `94.5%` pruned, `max_abs_diff 2.33e-9`, RSS `28.29 MB`; `stage8_stress_bench` (`120p`): **`18.53 MB` peak RSS** (`3.53 -> 18.32 MB`, `1,436` LRU evictions); `stage8_profile`: peak RSS **`53.10 MB`**, 150/300 DPI **`6.47`/`26.78 ms`**, `12 MP` sharpen/tone/Lanczos3 `134.36`/`203.17`/`204.55 ms` (Tier C), illum/sauvola `326.47`/`357.10 ms` (Tier B), DOCX/PDF 20p **`1.70`/`0.72 ms`** | **PASS** — All `1.1.0` GA Tier A (`<= 450 MB` RSS), Tier B, and Tier C latency/memory/pool budgets verified |

## `v1.2.0` Universal OCR, Searchable PDF & Batch Acceptance Benchmarks (`v1.2-4.1.1` — 2026-12-15)

| Benchmark / Scenario | Measured Result | Budget / Target | Status |
|---|---|---|---|
| **120-page Streaming Scanned PDF OCR (`v1_2_universal_ocr_acceptance`)** | **`260.2 ms`** total (`119` SQLite `SHA-256` cache hits) | Stream 1 page at a time | **PASS** |
| **120-page Streaming Peak Process RSS (`sample_process_rss_bytes`)** | **`31.8 MB`** | Tier A `<= 450 MB` | **PASS** |
| **Mixed 5-page Digital+Scanned PDF (`FullDocument`)** | `2` digital skipped, `3` scanned OCRed, `5/5` PDFium verified | Zero redundant digital OCR | **PASS** |
| **Mixed Folder Batch (PDF + PNG + BMP + 2-page TIFF)** | `4/4` tasks completed, `0` failed, original SHA-256 intact | Isolated per-doc execution | **PASS** |

## Stage 2 Auto-Restoration, Orientation & Clean-White Benchmarks (`2.2.2` — 2026-12-15)

> Measured via `cargo run --release -p docintel-bench --example stage2_preprocess_bench` (`1240x1754` A4 @ 150 DPI = `2.17 MP` RGB, Windows 11 x64 single-thread release build) and `cargo test -p docintel-core --test offline_real_scan_ocr --locked` (live ONNX `PaddleOcrEngine`).

| Benchmark / Metric | Before Preprocessing | After Stage 2 Pipeline | Budget / Gate | Status |
|---|---|---|---|---|
| **Deskew Accuracy (`-6.40°` tilted A4 scan)** | `6.400°` tilt | **`0.000°`** residual | `< 0.50°` | **PASS** |
| **Background `#FFFFFF` Luminance & Ratio (`bg_luma`)** | `118.09 / 255` | **`254.68 / 255` (`98.9%` `#FFFFFF`)** | `>= 250.0` / `>= 85%` | **PASS** |
| **PSNR / SSIM vs. Clean Reference** | `5.29 dB` / `0.7187` | **`33.48 dB` / `0.9895`** (`+28.19 dB`) | Positive gain, `SSIM >= 0.85` | **PASS** |
| **Live ONNX Real-Scan OCR CER (`degraded_doc_2026.png`)** | `0.7500` (`"06"`) | **`< 0.015`** (`"Doc 2026"`) | `CER < 0.015` | **PASS** |
| **A4 150 DPI Full Pipeline Latency (`preprocess_ms`)** | N/A | **`155.10 ms`** | Tier C `<= 250 ms` | **PASS** |
| **Process Peak RSS (`stage2_preprocess_bench`)** | N/A | **`34.70 MB`** | Tier A `<= 450 MB` | **PASS** |

## Stage 4 RSS, Tile Eviction, Adaptive EP & Thermal Benchmarks (`4.2.1` — 2026-12-15)

> Measured via `--release` Windows 11 x64 (`cargo run --release --locked -p docintel-bench --example stage4_efficiency_bench`, `stage8_ep_bench`, `stage8_stress_bench`, `v2_large_pdf_bench`).

| Benchmark / Metric | Before `4.2.1` | After `4.2.1` | Budget / Target | Status |
|---|---|---|---|---|
| **351-Page `TileCache` Window + Pressure Eviction (`stage4_efficiency_bench`)** | `1,437,696 B` (`351` pages) | Window: **`36,864 B` (`-97.4%`)**, Pressure `25%`: **`8,192 B` (`-99.4%` in `0.022 ms`)** | O(1) bounded RAM reclamation | **PASS** |
| **120-Page Tier A Stress Peak RSS (`stage8_stress_bench`)** | `18.95 MB` | **`15.52 MB` peak / `15.50 MB` end** (`-18.1%`) | Tier A `<= 450 MB` (`3.4%`) | **PASS** |
| **PDFium 150 DPI Tiled Render (`120p`, `stage8_stress_bench`)** | `786.60 ms` | **`661.74 ms`** (`1,436` LRU evictions) | Smooth streaming render | **PASS** |
| **Adaptive EP Routing & Thermal/RSS Clamping (`stage4_efficiency_bench`)** | Fixed thread hint | Nominal: **`Auto (2 threads)`**, Throttled: **`CpuOnly (Tiny, 1 thread, 50 ms cooldown)`** | No thread oversubscription | **PASS** |
| **ORT Level3 + Pruning (`stage8_ep_bench`)** | `2.015 ms` (Level0) | **`0.625 ms` Level3 (`3.22x`)**, Auto `0.848 ms` (`max_abs_diff = 2.33e-9`), RSS `28.48 MB` | Parity & pruning `94.5%` | **PASS** |
| **351-Page PDF Import & Inspect (`v2_large_pdf_bench`)** | `26.35 ms` / `1.29 ms` | **`22.49 ms`** extract / **`1.04 ms`** inspect / `53.96 ms` 20p render, RSS `12.87 MB` | `open_calls=1, pool_hits=41` | **PASS** |

## Stage 4 351-Page Scanned Book E2E Acceptance (`4.2.2` — 2026-12-15)

> Measured via `cargo test -p docintel-core --test stage4_351p_book_acceptance --locked -- --nocapture` and `python .agents/skills/qa-perf-verifier/scripts/run_qa_perf_gate.py --suite full`.

| Acceptance Gate | Observed Result | Threshold / Target | Status |
|---|---|---|---|
| **351-Page `576x792pt` Scanned Book Clean-Digital E2E (`stage4_351_page...`)** | **`351/351` pages**, `>= 300` SQLite cache hits, `351` FTS5 rows, valid `.docx`/`.txt`/`.md`/`.json`, RSS `< 450 MB` | Full 351p streaming `< 450 MB` RSS | **PASS** |
| **Clean `#FFFFFF` Visual Audit (Pages `0`, `175`, `350`)** | **`out_luma >= 245.0`**, **`out_white >= 0.85`**, `+15.0` gain vs raw warm paper (`orig_white < 0.5`) | `#FFFFFF` digital synthesis parity | **PASS** |
| **Live ONNX Book Scan + Diagram Isolation (`stage4_live_onnx...`)** | **`CER < 0.015`** on `"206"`, isolated flowchart crop, **`0` full-page `#1 Figure` leaks**, clean PDF `luma >= 235` / `white >= 0.78` | Accurate OCR + isolated figures | **PASS** |
| **Combined `4.2.2` Test Suite Runtime** | **`2/2` passed in `22.77s`** (debug test binary), full QA gate (`offline` + `deny` + `fmt` + `clippy` + `273/273` Rust + `analyze` + `117/117` Flutter) in **`1m56s`** | Full clean zero-warning sign-off | **PASS** |

## Stage 6 Scan Enhancement Upgrade Benchmarks (`6.2.1` — 2026-12-16)

> Measured via `cargo run --release --locked -p docintel-bench --example stage2_preprocess_bench` (`1240x1754` A4 @ 150 DPI = `2.17 MP` RGB, Windows 11 x64 `--release` build) with variance/shock-guarded `deblur_document_image`, cylindrical `dewarp_book_spine`, and stroke/diagram-guarded `suppress_bleed_through` active in `OcrPreprocessConfig::restoration_defaults()`.

| Benchmark / Metric | Degraded Input | After `6.2.1` Pipeline | Budget / Gate | Status |
|---|---|---|---|---|
| **Deskew Accuracy (`-6.40°` tilted A4 scan)** | `6.400°` tilt | **`0.000°`** residual | `< 0.50°` | **PASS** |
| **Background `#FFFFFF` Luminance & Ratio (`bg_luma`)** | `118.09 / 255` | **`254.68 / 255` (`98.9%` `#FFFFFF`)** | `>= 245.0` / `>= 85%` | **PASS** |
| **PSNR / SSIM vs. Clean Reference** | `5.29 dB` / `0.7187` | **`33.37 dB` / `0.9895`** (`+28.08 dB`) | Positive gain, `SSIM >= 0.85` | **PASS** |
| **A4 150 DPI Full Pipeline Latency (`preprocess_ms`)** | N/A | **`206.13 ms`** | Tier C `<= 250 ms` | **PASS** |
| **Process Peak RSS (`stage2_preprocess_bench`)** | N/A | **`34.72 MB`** | Tier A `<= 450 MB` (`7.7%`) | **PASS** |

## Stage 8 Multi-Threaded Page OCR & ORT Session Pool Benchmarks (`8.1.1` — 2026-12-16)

> Measured via `cargo run --release --locked -p docintel-bench --example stage8_ocr_pool_bench` (`24` A4-proportioned `1240x1754` @ 150 DPI scanned PDF pages, full `PdfOcrService` + Stage 2 `restoration_defaults()` + live pooled opset-17 CNN+MLP ONNX inference + Clean Digital reconstruction, Windows 11 x64 `14` logical cores).

| Benchmark / Metric | Sequential (`1` worker, `1` replica) | Parallel (`Auto` pool, `6/6` ORT replicas) | Budget / Gate | Status |
|---|---|---|---|---|
| **24-Page Scanned PDF OCR + Clean Digital Synthesis** | `5121.65 ms` (`4.69 pages/s`) | **`1312.09 ms` (`18.29 pages/s`)** -> **`3.90x` speedup** | `>= 2.00x` speedup | **PASS** |
| **SQLite `SHA-256` `ocr_page_cache` Warm Pass** | `5121.65 ms` | **`1120.69 ms` (`24/24` cache hits)** | Zero duplicate OCR | **PASS** |
| **ORT Session Pool Concurrency Telemetry** | `1` static session | **`6/6` replicas**, `24` pool hits, `peak_in_flight = 2` | Bounded lock-free inference | **PASS** |
| **Process Peak RSS (`stage8_ocr_pool_bench`)** | N/A | **`51.16 MB`** | Tier A `<= 450 MB` (`11.4%`) | **PASS** |

## Stage 14 Multi-Genre Fidelity QA Corpus Benchmarks (`14.1.1` — 2026-12-16)

> Measured via `cargo run --release --locked -p docintel-bench --example stage14_fidelity_bench` (Windows 11 x64 `--release` build) across all 8 document genres (`book`, `research_paper`, `form`, `invoice`, `multi_column`, `scanned_pdf`, `camera_capture`, `low_quality_scan`), validated alongside `crates/docintel-core/tests/fidelity_qa_gates.rs` and `crates/docintel-core/tests/visual_roundtrip_qa.rs`.

| Genre / Aggregate Metric | Line / Word Parity | Layout IoU / Coord Err | CER / SSIM / LPIPS-Proxy | BG Luma / Latency / RSS | Status |
|---|---|---|---|---|---|
| **`book` (`576x792pt`)** | `1.00` / `1.00` | `1.00` / `0.45 px` | `0.000` / `1.000` / `0.000` | `253.1` / `110.94 ms` | **PASS** |
| **`research_paper` (2-col + `P(Y \| X)`)** | `1.00` / `1.00` | `1.00` / `0.45 px` | `0.000` / `1.000` / `0.000` | `253.4` / `119.06 ms` | **PASS** |
| **`form` (fields + layout)** | `1.00` / `1.00` | `1.00` / `0.45 px` | `0.000` / `1.000` / `0.000` | `254.2` / `109.11 ms` | **PASS** |
| **`invoice` (table + numeric alignment)** | `1.00` / `1.00` | `1.00` / `0.45 px` | `0.047` / `1.000` / `0.000` | `251.8` / `97.89 ms` | **PASS** |
| **`multi_column` (3-col + sidebar)** | `1.00` / `1.00` | `1.00` / `0.45 px` | `0.000` / `1.000` / `0.000` | `254.3` / `98.25 ms` | **PASS** |
| **`scanned_pdf` (dual-stream restoration)** | `1.00` / `1.00` | `1.00` / `0.00 px` | `0.000` / `0.866` / `0.094` | `236.9` / `34.92 ms` | **PASS** |
| **`camera_capture` (shaded vignette)** | `1.00` / `1.00` | `1.00` / `0.00 px` | `0.000` / `0.863` / `0.097` | `235.2` / `32.78 ms` | **PASS** |
| **`low_quality_scan` (faded/low-contrast)** | `1.00` / `1.00` | `1.00` / `0.00 px` | `0.000` / `0.988` / `0.003` | `249.3` / `30.75 ms` | **PASS** |
| **8-Genre Aggregate (`stage14_fidelity_bench`)** | **`1.00`** / **`1.00`** | **`1.0000`** / **`0.450 px < 2px`** | **`0.0058`** / **`0.9646`** / **`0.0242`** | **`646.17 ms` total / `23.12 MB` RSS (`<= 450 MB`)** | **PASS** |

## Stage 18 351-Page Book, Tier-A MRC & OCR Pool Verification (`18.1.2` — 2026-12-17)

> Measured after Stages 15–17 coordinate unification, body font quantization, CTC padding/spacing, and MRC separation via `cargo test -p docintel-core --test stage4_351p_book_acceptance --locked` and `cargo run --release --locked -p docintel-bench --example stage8_ocr_pool_bench` (Windows 11 x64, `14` logical cores).

| Benchmark / Acceptance Gate | Measured Performance / Memory | Budget / Gate | Status |
|---|---|---|---|
| **351-Page Clean Digital Book E2E (`stage4_351p_book_acceptance`)** | **`81.38 MB`** Peak RSS, **`0`** full-page figure leaks across 351 pages | Peak RSS `<= 450 MB`, `0` figure leaks | **PASS** |
| **351-Page Tier-A MRC (`EnhancedScanMrc`, `1` worker)** | **`74.91 MB`** Peak RSS across 351 pages, `1:1` PDFium text + clean `#FFFFFF` paper | Peak RSS `<= 450 MB` (`16.6%`) | **PASS** |
| **24-Page A4 150 DPI OCR Pool (`stage8_ocr_pool_bench` `--release`)** | Seq `5445.80 ms` (`4.41 p/s`) → Par **`1283.54 ms` (`18.70 p/s`, `4.24x` speedup)**, Cache `1257.50 ms` (`24/24` hits), **`43.77 MB`** Peak RSS | Speedup `>= 2.00x`, Peak RSS `<= 450 MB` (`9.7%`) | **PASS** |

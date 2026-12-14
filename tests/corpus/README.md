# Representative Document Test Corpus (`tests/corpus/`)

Synthetic, privacy-safe, deterministic test fixtures covering the 10 validation categories defined in [TESTING.md](../../TESTING.md):

| Category | Directory / Fixture | Subphase Introduced |
|---|---|---|
| 1. Clean digital PDFs | `tests/corpus/clean/sample_3page.pdf` | `2.1.1` |
| 10. Corrupted & malicious inputs (PDF / ZIP / Image / ONNX) | `tests/corpus/malicious/{empty,bad_header,truncated,nested_bomb,js_openaction,xref_cycle}.pdf`, `zip_{bomb_ratio,bomb_spoofed_header,slip_traversal,slip_backslash}.zip`, `truncated.zip`, `png_dimension_bomb.png`, `png_truncated.png`, `bad_header.jpg`, `malformed_onnx_depth.onnx` | `2.1.1`, `8.5.1` |
| 2–9. Scans, rotated/skewed, multilingual, tables/math, complex/multi-column, images, 100+ page stress | Populated across Stages `2.2`–`8.4` | `2.2`–`8.4` |

> **Privacy Rule:** Never commit real personal, confidential, or copyrighted user documents into `tests/corpus/`. All fixtures are synthetic or permissively licensed test samples.

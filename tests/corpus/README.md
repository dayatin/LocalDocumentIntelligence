# Representative Document Test Corpus (`tests/corpus/`)

Synthetic, privacy-safe, deterministic test fixtures covering the 10 validation categories defined in [TESTING.md](../../TESTING.md):

| Category | Directory / Fixture | Subphase Introduced |
|---|---|---|
| 1. Clean digital PDFs | `tests/corpus/clean/sample_3page.pdf` | `2.1.1` |
| 10. Corrupted & malicious inputs | `tests/corpus/malicious/{empty,bad_header,truncated,nested_bomb}.pdf` | `2.1.1` |
| 2–9. Scans, rotated/skewed, multilingual, tables/math, complex/multi-column, images, 100+ page stress | Populated across Stages `2.2`–`4.8` | `2.2`–`4.8` |

> **Privacy Rule:** Never commit real personal, confidential, or copyrighted user documents into `tests/corpus/`. All fixtures are synthetic or permissively licensed test samples.

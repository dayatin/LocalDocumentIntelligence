---
name: pdf-processing-rendering
description: >-
  Use this skill when implementing or debugging PDF parsing, PDFium rendering,
  page manipulation (merge/split/rotate/extract), metadata editing, annotations,
  searchable PDF text layers, or PDF exports in crates/docintel-pdf.
---

# PDF Processing and Rendering

## Purpose
Deliver high-fidelity, memory-safe, malicious-input-hardened PDF rendering and manipulation using the hybrid PDFium (`pdfium-render`) + pure-Rust (`lopdf`/`pdf-writer`) architecture (`ADR-003`).

## Invocation Conditions
- Working on `crates/docintel-pdf` or `crates/docintel-reconstruct` PDF emitters.
- Handling PDFium native library loading, tiled rendering, page operations, annotations, or text/image extraction.

## Instructions
1. Validate file size, page count, and nesting depth against `ResourceLimits` before parsing or rendering.
2. Use PDFium (`pdfium-render`) for accurate page rendering, embedded text/image extraction, and complex PDF compatibility; use `lopdf` / `pdf-writer` for structural edits (merge, split, reorder, rotate, metadata, invisible OCR text layers).
3. Render large/high-DPI pages progressively using bounded tile caches (Tier A <= 96 MB, Tier B <= 256 MB, Tier C <= 512 MB).
4. Write mutated PDFs atomically (write to RAII temp file → validate → rename) so failures never corrupt source files.
5. Validate every output PDF by reopening it and verifying page count, page order, dimensions, metadata, and text/annotation round-trip.

## Tools
- `cargo test -p docintel-pdf`, pinned PDFium binaries (`native_deps.lock.json`), test PDF corpus.

## Constraints
- **NEVER** introduce AGPL/GPL PDF engines (MuPDF, Poppler).
- Never load all pages of a PDF into memory simultaneously.
- Never silently drop pages, annotations, or metadata without returning a structured warning.

## Expected Outputs
- Verified `docintel-pdf` implementation and tests covering clean, multi-column, large, rotated, and corrupted/malicious PDFs.

## Validation Checklist
- [ ] Output PDFs reopen cleanly in PDFium and `lopdf` with verified page count and ordering.
- [ ] Corrupted/malicious PDF tests return `DocIntelError` without panics or OOM.
- [ ] 150/300 DPI render latency meets `0.2.4` performance budgets.
- [ ] Zero network dependencies in `docintel-pdf`.

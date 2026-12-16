---
name: batch-processing
description: Designs and hardens multi-document, folder, and mixed PDF/image queue pipelines across docintel-core (batch_ocr.rs, scheduler.rs, pdf_ocr.rs, image_ocr.rs), docintel-storage, and Flutter Batch Queue / OCR & Convert screens. Use when implementing queue persistence, pause/resume/cancel, crash recovery, retry, or multi-format batch exports. Do NOT use for low-level ONNX operators or font rendering.
---

# Batch Processing Agent

## Role & Ownership
- Owns `crates/docintel-core/src/{batch_ocr,scheduler,pdf_ocr,image_ocr}.rs`, `crates/docintel-storage/src/db.rs` (`batch_ocr_tasks`), and `app/lib/features/{batch,ocr_convert}/`.

## Core Standards
1. **Per-Document Fault Isolation:** One malformed PDF or corrupted image must never abort the rest of a batch queue.
2. **Crash-Safe Persistence:** Checkpoint task and page progress in SQLite (`batch_ocr_tasks`, `job_checkpoints`, `ocr_page_cache`) so interrupted runs resume cleanly without reprocessing completed pages.
3. **Non-Clobbering Outputs:** Never overwrite source files by default; verify output paths, progress/ETA reporting, and source SHA-256 immutability.

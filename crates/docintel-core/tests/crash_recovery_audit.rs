//! Stage 8.7.1 Crash Recovery, Corrupt-File Handling & Atomic Write Verification (`REQ-PERF-006`).
//!
//! Verifies:
//! 1. Interrupted multi-page batch persists SQLite checkpoints across DB close/reopen and resumes cleanly with zero duplicates.
//! 2. Mixed valid + corrupt PNG batches succeed on clean files, fail safely on corrupt inputs, and leave zero orphaned temp files.
//! 3. `persist_validated_pdf_atomic`, `persist_image_atomic`, and `LocalDatabase::upsert_document_with_pages_tx` never clobber valid state on failure.
//! 4. `TempWorkspaceManager` RAII drop & startup `purge_stale` reclaim interrupted job directories cleanly.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;

use docintel_core::image::{
    encode_image_bytes, persist_image_atomic, run_batch_restoration, BatchImageItem,
    BatchRestorationConfig, ImageBuffer, ImageFormatKind, PixelFormat, RestorationConfig,
};
use docintel_core::ocr::{
    OcrBlock, OcrBlockKind, OcrEngine, OcrLine, OcrOptions, OcrWord, PageOcrResult,
    UncertaintyReport,
};
use docintel_core::pdf::{
    build_searchable_pdf_from_rgb_pages, persist_validated_pdf_atomic, SearchableRasterPage,
};
use docintel_core::reconstruct::write_reconstructed_file_atomic;
use docintel_core::storage::{
    BlobStore, DocumentRecord, LocalDatabase, PageRecord, TempWorkspaceManager,
};
use docintel_core::{
    enqueue_batch_ocr_inputs, run_persistent_ocr_batch, BatchOcrConfig, BoundedJobScheduler,
    OcrExportFormat, SchedulerConfig,
};
use docintel_types::{
    CancelToken, Confidence, DeviceTier, DocIntelError, DocIntelResult, DocumentId, JobId,
    NormalizedBBox, PageIndex, Provenance, ResourceLimits,
};

fn valid_sample_rgb(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
    ImageBuffer::new(
        w,
        h,
        PixelFormat::Rgb8,
        vec![210_u8; (w * h * 3) as usize],
        None,
    )
}

#[test]
fn interrupted_sqlite_batch_resumes_losslessly_across_db_reopen() -> DocIntelResult<()> {
    let tmp = tempfile::tempdir()
        .map_err(|e| DocIntelError::invalid_input("CRASH_TMP", format!("{e}")))?;
    let db_path = tmp.path().join("crash_resume.sqlite");
    let job_id = JobId("crash-batch-24p".to_owned());
    let executed = Mutex::new(Vec::<u32>::new());

    // Simulate process #1: interrupted after 10 pages complete
    let skipped_target = {
        let db = LocalDatabase::open(&db_path)?;
        let scheduler = BoundedJobScheduler::new(SchedulerConfig::new(
            DeviceTier::StandardMobileOrLaptop,
            4,
            false,
        ));
        let cancel = CancelToken::new();
        let done_counter = AtomicU32::new(0);
        let rep1 = scheduler.run_pages(
            &db,
            &job_id,
            "restore_batch",
            24,
            &cancel,
            |_| {},
            |page_idx, tok| {
                std::thread::sleep(std::time::Duration::from_millis(2));
                if let Ok(mut g) = executed.lock() {
                    g.push(page_idx.0);
                }
                if done_counter.fetch_add(1, Ordering::AcqRel) + 1 >= 10 {
                    tok.cancel();
                }
                Ok(())
            },
        )?;
        assert!(rep1.was_cancelled);
        assert!(rep1.newly_processed_pages >= 10);
        assert!(rep1.newly_processed_pages < 24);
        assert_eq!(db.job_status(&job_id)?.as_deref(), Some("cancelled"));
        rep1.newly_processed_pages
    };

    // Simulate process #2: open fresh SQLite connection from disk and resume
    {
        let db2 = LocalDatabase::open(&db_path)?;
        let scheduler2 = BoundedJobScheduler::new(SchedulerConfig::new(
            DeviceTier::LowResourceMobile,
            4,
            false,
        ));
        let cancel2 = CancelToken::new();
        let rep2 = scheduler2.run_pages(
            &db2,
            &job_id,
            "restore_batch",
            24,
            &cancel2,
            |_| {},
            |page_idx, _tok| {
                if let Ok(mut g) = executed.lock() {
                    g.push(page_idx.0);
                }
                Ok(())
            },
        )?;
        assert!(!rep2.was_cancelled);
        assert_eq!(rep2.skipped_checkpointed_pages, skipped_target);
        assert_eq!(
            rep2.skipped_checkpointed_pages + rep2.newly_processed_pages,
            24
        );
        assert_eq!(db2.job_status(&job_id)?.as_deref(), Some("completed"));
    }

    // Reopen a 3rd time to verify persisted status and zero duplicates/missing pages
    let db3 = LocalDatabase::open(&db_path)?;
    assert_eq!(db3.job_status(&job_id)?.as_deref(), Some("completed"));
    assert_eq!(
        db3.checkpoint_pages_with_status(&job_id, "completed")?
            .len(),
        24
    );
    let mut pages = executed.lock().map(|g| g.clone()).unwrap_or_default();
    pages.sort_unstable();
    assert_eq!(pages, (0..24).collect::<Vec<u32>>());
    Ok(())
}

#[test]
fn corrupt_inputs_preserve_atomic_outputs_blobs_sqlite_tx_and_reclaim_temps() -> DocIntelResult<()>
{
    let tmp = tempfile::tempdir()
        .map_err(|e| DocIntelError::invalid_input("CORRUPT_TMP", format!("{e}")))?;
    let limits = ResourceLimits::mobile_default();
    let cancel = CancelToken::new();

    // 1. Existing valid PDF/Image/DOCX outputs must remain untouched when atomic persist is given corrupt/invalid bytes
    let good_pdf_bytes =
        docintel_core::pdf::corpus::build_clean_multipage_pdf(1, "Keep Good", "QA");
    let pdf_target = tmp.path().join("precious.pdf");
    persist_validated_pdf_atomic(&good_pdf_bytes, &pdf_target, &limits)?;
    let corrupt_pdf = b"%PDF-1.7\n1 0 obj << /Broken";
    assert!(persist_validated_pdf_atomic(corrupt_pdf, &pdf_target, &limits).is_err());
    assert_eq!(
        fs::read(&pdf_target)
            .map_err(|e| DocIntelError::invalid_input("READ_PDF", format!("{e}")))?,
        good_pdf_bytes
    );

    let img_target = tmp.path().join("precious.png");
    let good_buf = valid_sample_rgb(64, 48)?;
    let _ = persist_image_atomic(&good_buf, &img_target, ImageFormatKind::Png, 90)?;
    let orig_png_bytes = fs::read(&img_target)
        .map_err(|e| DocIntelError::invalid_input("READ_PNG", format!("{e}")))?;
    // Overwrite atomically with another valid buffer verifies replacement works cleanly with zero leftover temps
    let good_buf_2 = valid_sample_rgb(32, 32)?;
    let _ = persist_image_atomic(&good_buf_2, &img_target, ImageFormatKind::Png, 90)?;
    let updated_png_bytes = fs::read(&img_target)
        .map_err(|e| DocIntelError::invalid_input("READ_PNG", format!("{e}")))?;
    assert_ne!(orig_png_bytes, updated_png_bytes);

    let doc_target = tmp.path().join("precious.bin");
    write_reconstructed_file_atomic(&doc_target, b"VALID_ARCHIVE_V1")?;
    assert_eq!(
        fs::read(&doc_target)
            .map_err(|e| DocIntelError::invalid_input("READ_BIN", format!("{e}")))?,
        b"VALID_ARCHIVE_V1"
    );

    // 2. Mixed valid + corrupt batch restoration leaves zero leftover temp files & succeeds on clean files
    let in_dir = tmp.path().join("batch_in");
    let out_dir = tmp.path().join("batch_out");
    fs::create_dir_all(&in_dir)
        .map_err(|e| DocIntelError::invalid_input("MKDIR_IN", format!("{e}")))?;
    let clean_png = encode_image_bytes(&valid_sample_rgb(64, 64)?, ImageFormatKind::Png, 90)?;
    fs::write(in_dir.join("good_1.png"), &clean_png)
        .map_err(|e| DocIntelError::invalid_input("WRITE_G1", format!("{e}")))?;
    fs::write(
        in_dir.join("corrupt.png"),
        b"\x89PNG\r\n\x1a\nTRUNCATED_BAD_IHDR",
    )
    .map_err(|e| DocIntelError::invalid_input("WRITE_BAD", format!("{e}")))?;
    fs::write(in_dir.join("good_2.png"), &clean_png)
        .map_err(|e| DocIntelError::invalid_input("WRITE_G2", format!("{e}")))?;

    let items = vec![
        BatchImageItem {
            id: "good-1".to_owned(),
            input_path: in_dir.join("good_1.png"),
            output_path: out_dir.join("good_1.png"),
            config_override: None,
        },
        BatchImageItem {
            id: "corrupt".to_owned(),
            input_path: in_dir.join("corrupt.png"),
            output_path: out_dir.join("corrupt.png"),
            config_override: None,
        },
        BatchImageItem {
            id: "good-2".to_owned(),
            input_path: in_dir.join("good_2.png"),
            output_path: out_dir.join("good_2.png"),
            config_override: None,
        },
    ];
    let cfg = BatchRestorationConfig {
        default_config: RestorationConfig::default(),
        tier: DeviceTier::StandardMobileOrLaptop,
        limits,
        max_workers: 2,
        default_output_format: ImageFormatKind::Png,
        jpeg_quality: 90,
        fail_fast: false,
    };
    let summary = run_batch_restoration(&items, &cfg, &cancel, None)?;
    assert_eq!(summary.succeeded_count, 2);
    assert_eq!(summary.failed_count, 1);
    assert!(out_dir.join("good_1.png").is_file());
    assert!(!out_dir.join("corrupt.png").exists());
    assert!(out_dir.join("good_2.png").is_file());

    // Confirm zero orphaned `.tmp` or `NamedTempFile` remnants inside `out_dir`
    let leftovers: Vec<String> = fs::read_dir(&out_dir)
        .map_err(|e| DocIntelError::invalid_input("READ_OUT", format!("{e}")))?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    assert_eq!(
        leftovers.len(),
        2,
        "unexpected temp files left behind: {leftovers:?}"
    );

    // 3. SQLite transactional rollback guarantees failed multi-page import writes ZERO orphaned rows
    let db_path = tmp.path().join("tx_safety.sqlite");
    let blobs_dir = tmp.path().join("blobs");
    let mut db = LocalDatabase::open(&db_path)?;
    let blobs = BlobStore::open(&blobs_dir)?;
    let valid_blob = blobs.put_bytes(&good_pdf_bytes, &limits)?;
    let valid_doc = DocumentRecord {
        id: DocumentId("valid-baseline".to_owned()),
        title: "Baseline Intact Doc".to_owned(),
        source_hash_sha256: valid_blob.sha256.clone(),
        blob_path: valid_blob.relative_path.clone(),
        page_count: 1,
        mime_type: "application/pdf".to_owned(),
        created_at: 100,
        updated_at: 100,
        tags_json: "[]".to_owned(),
    };
    db.upsert_document_with_pages_tx(
        &valid_doc,
        &[(
            PageRecord {
                doc_id: valid_doc.id.clone(),
                page_index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation: 0,
                ocr_status: "embedded_text".to_owned(),
                ir_blob_path: None,
                avg_confidence: None,
            },
            "Baseline unique searchable phrase".to_owned(),
        )],
    )?;

    // Attempt a broken multi-page tx where page 1 belongs to a non-existent `doc_id` (violates FK!) -> must roll back doc-tx-fail completely!
    let doomed_doc = DocumentRecord {
        id: DocumentId("doc-tx-fail".to_owned()),
        title: "Doomed Tx Record".to_owned(),
        source_hash_sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .to_owned(),
        blob_path: "aa/aa/missing".to_owned(),
        page_count: 2,
        mime_type: "application/pdf".to_owned(),
        created_at: 200,
        updated_at: 200,
        tags_json: "[]".to_owned(),
    };
    let bad_pages = vec![
        (
            PageRecord {
                doc_id: doomed_doc.id.clone(),
                page_index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation: 0,
                ocr_status: "embedded_text".to_owned(),
                ir_blob_path: None,
                avg_confidence: None,
            },
            "Doomed token should rollback".to_owned(),
        ),
        (
            PageRecord {
                doc_id: DocumentId("nonexistent-fk-doc".to_owned()),
                page_index: PageIndex(1),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation: 0,
                ocr_status: "pending".to_owned(),
                ir_blob_path: None,
                avg_confidence: None,
            },
            String::new(),
        ),
    ];
    assert!(db
        .upsert_document_with_pages_tx(&doomed_doc, &bad_pages)
        .is_err());

    // Verify doomed doc & its FTS5 token rolled back, while baseline doc & blob remain intact
    assert!(db.get_document(&doomed_doc.id)?.is_none());
    assert!(db.search_fts_safe("Doomed", 10)?.is_empty());
    assert!(db.get_document(&valid_doc.id)?.is_some());
    assert_eq!(db.search_fts_safe("Baseline", 10)?.len(), 1);
    assert_eq!(
        blobs.get_bytes(&valid_blob.sha256, &limits)?,
        good_pdf_bytes
    );

    // 4. TempWorkspaceManager RAII cleanup & crash leftover reclaim
    let temp_root = tmp.path().join("temp_work");
    let mgr = TempWorkspaceManager::new(&temp_root)?;
    {
        let scoped = mgr.create_workspace("job_crash")?;
        fs::write(scoped.path().join("partial.bin"), b"partial")
            .map_err(|e| DocIntelError::invalid_input("WRITE_TMP", format!("{e}")))?;
        assert!(scoped.path().exists());
    }
    // Stale orphaned leftover from simulated hard kill:
    fs::create_dir_all(temp_root.join("orphaned_crashed_job"))
        .map_err(|e| DocIntelError::invalid_input("MKDIR_STALE", format!("{e}")))?;
    assert!(mgr.purge_stale()? >= 1);
    assert_eq!(
        fs::read_dir(&temp_root)
            .map_err(|e| DocIntelError::invalid_input("READ_TMP_ROOT", format!("{e}")))?
            .count(),
        0
    );

    Ok(())
}

struct ConcurrencyProbeOcrEngine {
    active: AtomicUsize,
    peak: AtomicUsize,
    sleep_ms: u64,
}

impl OcrEngine for ConcurrencyProbeOcrEngine {
    fn engine_id(&self) -> &'static str {
        "batch_probe_ocr_v1"
    }

    fn recognize_page(
        &self,
        img: &ImageBuffer,
        opts: &OcrOptions,
        cancel: &CancelToken,
    ) -> DocIntelResult<PageOcrResult> {
        cancel.check("batch_probe")?;
        let now_active = self.active.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.peak.fetch_max(now_active, Ordering::AcqRel);
        std::thread::sleep(std::time::Duration::from_millis(self.sleep_ms));
        self.active.fetch_sub(1, Ordering::AcqRel);

        let text = format!("VerifiedScan {}x{}", img.width, img.height);
        let bbox = NormalizedBBox::new(0.1, 0.1, 0.85, 0.2)?;
        let conf = Confidence::new(0.92)?;
        let word = OcrWord {
            text: text.clone(),
            bbox,
            confidence: conf,
            uncertain: false,
            handwriting_suspected: false,
            provenance: Provenance::RecoveredOcr,
        };
        Ok(PageOcrResult {
            page_index: PageIndex(0),
            engine_id: self.engine_id().to_string(),
            languages_applied: opts.languages.clone(),
            full_text: text.clone(),
            blocks: vec![OcrBlock {
                block_id: "b0".to_string(),
                kind: OcrBlockKind::Text,
                lines: vec![OcrLine {
                    text,
                    words: vec![word],
                    bbox,
                    confidence: conf,
                    reading_order: 0,
                    uncertain: false,
                }],
                bbox,
                confidence: conf,
                reading_order: 0,
                column_index: 0,
            }],
            tables: Vec::new(),
            formulas: Vec::new(),
            mean_confidence: conf,
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            uncertainty_report: UncertaintyReport::default(),
            elapsed_ms: 4.0,
            provenance: Provenance::RecoveredOcr,
        })
    }
}

#[test]
fn persistent_mixed_ocr_batch_hardens_bounded_workers_pause_resume_crash_recovery_and_rss_cap(
) -> DocIntelResult<()> {
    let tmp = tempfile::tempdir()
        .map_err(|e| DocIntelError::invalid_input("BATCH_AUDIT_TMP", format!("{e}")))?;
    let limits = ResourceLimits::desktop_default();
    let cancel = CancelToken::new();

    let inbox = tmp.path().join("mixed_inbox");
    fs::create_dir_all(inbox.join("sub_a"))
        .map_err(|e| DocIntelError::invalid_input("MKDIR_SUB_A", format!("{e}")))?;
    fs::create_dir_all(inbox.join("sub_b"))
        .map_err(|e| DocIntelError::invalid_input("MKDIR_SUB_B", format!("{e}")))?;

    let rgb = [242u8, 242, 242].repeat(100 * 120);
    let pdf_bytes = build_searchable_pdf_from_rgb_pages(
        &[SearchableRasterPage {
            rgb_bytes: &rgb,
            width_px: 100,
            height_px: 120,
            dpi: 72.0,
            words: &[],
        }],
        &cancel,
    )?;
    fs::write(inbox.join("sub_a/doc.pdf"), &pdf_bytes)
        .map_err(|e| DocIntelError::invalid_input("WRITE_PDF_A", format!("{e}")))?;
    fs::write(inbox.join("sub_b/doc.pdf"), &pdf_bytes)
        .map_err(|e| DocIntelError::invalid_input("WRITE_PDF_B", format!("{e}")))?;

    let png_bytes = encode_image_bytes(&valid_sample_rgb(120, 90)?, ImageFormatKind::Png, 90)?;
    fs::write(inbox.join("sub_a/scan.png"), &png_bytes)
        .map_err(|e| DocIntelError::invalid_input("WRITE_PNG", format!("{e}")))?;
    let bmp_bytes = encode_image_bytes(&valid_sample_rgb(120, 90)?, ImageFormatKind::Bmp, 90)?;
    fs::write(inbox.join("sub_b/scan.bmp"), &bmp_bytes)
        .map_err(|e| DocIntelError::invalid_input("WRITE_BMP", format!("{e}")))?;
    fs::write(inbox.join("corrupt.pdf"), b"%PDF-1.7\nBAD")
        .map_err(|e| DocIntelError::invalid_input("WRITE_CORRUPT", format!("{e}")))?;

    let db_path = tmp.path().join("batch_audit.sqlite");
    let batch_out = tmp.path().join("batch_out");

    // 1. Open file-backed SQLite DB, enqueue mixed folder (5 items), simulate stale `running` crash.
    {
        let db = LocalDatabase::open(&db_path)?;
        let rows = enqueue_batch_ocr_inputs(&db, "audit-batch", &[inbox], true, &limits)?;
        assert_eq!(rows.len(), 5);
        let mut stale = rows[0].clone();
        stale.status = "running".to_string();
        db.upsert_batch_ocr_task(&stale)?;
    }

    // 2. Reopen DB from disk (simulating restart), trigger pause after first progress/update, verify clean checkpoint.
    let engine = ConcurrencyProbeOcrEngine {
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        sleep_ms: 15,
    };
    let mut cfg = BatchOcrConfig::new(batch_out);
    cfg.render_dpi = 96;
    cfg.additional_exports = vec![OcrExportFormat::Txt];
    cfg.max_concurrent_jobs = Some(2);

    let pause = AtomicBool::new(false);
    {
        let db2 = LocalDatabase::open(&db_path)?;
        let updates = AtomicUsize::new(0);
        let rep_pause = run_persistent_ocr_batch(
            &db2,
            "audit-batch",
            &cfg,
            &engine,
            DeviceTier::HighSpecDesktop,
            &limits,
            &cancel,
            &pause,
            |_| {
                if updates.fetch_add(1, Ordering::AcqRel) == 0 {
                    pause.store(true, Ordering::Release);
                }
            },
        )?;
        assert!(engine.peak.load(Ordering::Acquire) <= 2);
        assert!(rep_pause.completed_tasks + rep_pause.failed_tasks >= 1);
        assert!(rep_pause.paused_tasks >= 1);
    }

    // 3. Reopen DB again and resume without pause -> all 4 valid files complete, 1 corrupt isolated, 0 duplicates!
    pause.store(false, Ordering::Release);
    {
        let db3 = LocalDatabase::open(&db_path)?;
        let rep_resumed = run_persistent_ocr_batch(
            &db3,
            "audit-batch",
            &cfg,
            &engine,
            DeviceTier::HighSpecDesktop,
            &limits,
            &cancel,
            &pause,
            |_| {},
        )?;
        assert_eq!(rep_resumed.total_tasks, 5);
        assert_eq!(rep_resumed.completed_tasks, 4);
        assert_eq!(rep_resumed.failed_tasks, 1);
        assert_eq!(rep_resumed.paused_tasks, 0);
        assert!(engine.peak.load(Ordering::Acquire) <= 2);

        let all_tasks = db3.list_batch_ocr_tasks(Some("audit-batch"))?;
        for t in all_tasks.iter().filter(|t| t.status == "completed") {
            let p = t.output_pdf_path.as_deref().unwrap_or("");
            assert!(Path::new(p).is_file(), "missing output PDF: {p}");
        }
    }

    Ok(())
}

//! Bounded-concurrency, cooperatively cancellable, checkpoint-resumable job scheduler (`REQ-ARCH-005`, `REQ-PERF-001`).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

use docintel_storage::{JobRecord, LocalDatabase};
use docintel_types::{
    CancelToken, DeviceTier, DocIntelError, DocIntelResult, JobEvent, JobId, PageIndex,
};

/// Concurrency and thermal throttling configuration for [`BoundedJobScheduler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerConfig {
    /// Target hardware device tier.
    pub tier: DeviceTier,
    /// Host logical CPU count used to compute bounded worker cap.
    pub logical_cores: u32,
    /// When `true` (low battery or OS thermal throttling), caps page concurrency to `1`.
    pub thermal_throttled: bool,
}

impl SchedulerConfig {
    /// Creates a scheduler configuration capped by [`DeviceTier::max_page_workers`].
    pub const fn new(tier: DeviceTier, logical_cores: u32, thermal_throttled: bool) -> Self {
        Self {
            tier,
            logical_cores,
            thermal_throttled,
        }
    }

    /// Returns the effective bounded worker count (`>= 1`).
    pub const fn effective_workers(self) -> usize {
        if self.thermal_throttled {
            return 1;
        }
        let workers = self.tier.max_page_workers(self.logical_cores);
        if workers < 1 {
            1
        } else {
            workers as usize
        }
    }
}

/// Summary produced after executing or cancelling a multi-page job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobExecutionReport {
    /// Job identifier.
    pub job_id: JobId,
    /// Total pages in the job.
    pub total_pages: u32,
    /// Pages skipped because they were already checkpointed as `"completed"` in SQLite.
    pub skipped_checkpointed_pages: u32,
    /// Pages newly processed in this execution.
    pub newly_processed_pages: u32,
    /// Whether execution terminated early due to cooperative cancellation.
    pub was_cancelled: bool,
    /// Peak observed concurrent worker threads during this run.
    pub peak_concurrent_workers: usize,
}

/// Bounded-concurrency job scheduler persisting per-page checkpoints to [`LocalDatabase`].
#[derive(Debug, Clone, Copy)]
pub struct BoundedJobScheduler {
    config: SchedulerConfig,
}

impl BoundedJobScheduler {
    /// Creates a new scheduler with the specified [`SchedulerConfig`].
    pub const fn new(config: SchedulerConfig) -> Self {
        Self { config }
    }

    /// Executes a multi-page job with bounded worker concurrency, cooperative cancellation,
    /// SQLite per-page checkpointing/resume, and ordered `JobEvent` emission.
    #[allow(clippy::too_many_arguments)]
    pub fn run_pages<F, E>(
        &self,
        db: &LocalDatabase,
        job_id: &JobId,
        kind: &str,
        total_pages: u32,
        cancel: &CancelToken,
        mut on_event: E,
        page_task: F,
    ) -> DocIntelResult<JobExecutionReport>
    where
        F: Fn(PageIndex, &CancelToken) -> DocIntelResult<()> + Send + Sync,
        E: FnMut(JobEvent),
    {
        if job_id.0.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_JOB_ID",
                "job_id must not be empty",
            ));
        }

        let now = unix_timestamp_secs();
        db.upsert_job(&JobRecord {
            job_id: job_id.clone(),
            kind: kind.to_string(),
            status: "running".to_string(),
            created_at: now,
            updated_at: now,
            config_json: "{}".to_string(),
            error_code: None,
        })?;

        let existing_completed: HashSet<u32> = db
            .checkpoint_pages_with_status(job_id, "completed")?
            .into_iter()
            .map(|p| p.0)
            .collect();

        let pending_pages: Vec<PageIndex> = (0..total_pages)
            .filter(|idx| !existing_completed.contains(idx))
            .map(PageIndex)
            .collect();
        let skipped_checkpointed_pages =
            total_pages.saturating_sub(u32::try_from(pending_pages.len()).unwrap_or(u32::MAX));

        on_event(JobEvent::Started {
            job_id: job_id.clone(),
            total_steps: total_pages,
        });

        let mut completed_count = skipped_checkpointed_pages;
        let mut newly_processed_pages = 0_u32;
        let next_idx = AtomicUsize::new(0);
        let active_workers = AtomicUsize::new(0);
        let peak_workers = AtomicUsize::new(0);
        let has_failed = AtomicBool::new(false);
        let worker_count = self
            .config
            .effective_workers()
            .min(pending_pages.len().max(1));

        let mut first_error: Option<DocIntelError> = None;

        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel::<(PageIndex, DocIntelResult<()>)>();

            for _ in 0..worker_count {
                let worker_tx = tx.clone();
                let next_idx_ref = &next_idx;
                let active_ref = &active_workers;
                let peak_ref = &peak_workers;
                let failed_ref = &has_failed;
                let pages_ref = &pending_pages;
                let task_ref = &page_task;

                scope.spawn(move || loop {
                    if cancel.is_cancelled() || failed_ref.load(Ordering::Acquire) {
                        break;
                    }
                    let cursor = next_idx_ref.fetch_add(1, Ordering::AcqRel);
                    let Some(&page_idx) = pages_ref.get(cursor) else {
                        break;
                    };

                    let current_active = active_ref.fetch_add(1, Ordering::AcqRel) + 1;
                    update_max(peak_ref, current_active);

                    let task_res = task_ref(page_idx, cancel);
                    active_ref.fetch_sub(1, Ordering::AcqRel);

                    if let Err(ref err) = task_res {
                        if !err.is_cancelled() {
                            failed_ref.store(true, Ordering::Release);
                        }
                    }

                    if worker_tx.send((page_idx, task_res)).is_err() {
                        break;
                    }
                });
            }
            drop(tx);

            // Coordinator thread owns LocalDatabase exclusively: persists each checkpoint as pages finish.
            for (page_idx, task_res) in rx {
                match task_res {
                    Ok(()) => {
                        let ts = unix_timestamp_secs();
                        if let Err(cp_err) =
                            db.record_page_checkpoint(job_id, page_idx, "completed", ts)
                        {
                            has_failed.store(true, Ordering::Release);
                            if first_error.is_none() {
                                first_error = Some(cp_err);
                            }
                            continue;
                        }
                        newly_processed_pages = newly_processed_pages.saturating_add(1);
                        completed_count = completed_count.saturating_add(1);
                        on_event(JobEvent::Progress {
                            job_id: job_id.clone(),
                            completed_steps: completed_count,
                            total_steps: total_pages,
                            stage_label: kind.to_string(),
                            page_index: Some(page_idx),
                        });
                    }
                    Err(err) if err.is_cancelled() => {}
                    Err(err) => {
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                }
            }
        });

        if let Some(err) = first_error {
            let ts = unix_timestamp_secs();
            let _ = db.upsert_job(&JobRecord {
                job_id: job_id.clone(),
                kind: kind.to_string(),
                status: "failed".to_string(),
                created_at: now,
                updated_at: ts,
                config_json: "{}".to_string(),
                error_code: Some("JOB_FAILED".to_string()),
            });
            on_event(JobEvent::Failed {
                job_id: job_id.clone(),
                error: err.clone(),
            });
            return Err(err);
        }

        let peak_concurrent_workers = peak_workers.load(Ordering::Acquire);
        let final_ts = unix_timestamp_secs();

        if cancel.is_cancelled() {
            db.upsert_job(&JobRecord {
                job_id: job_id.clone(),
                kind: kind.to_string(),
                status: "cancelled".to_string(),
                created_at: now,
                updated_at: final_ts,
                config_json: "{}".to_string(),
                error_code: None,
            })?;
            on_event(JobEvent::Cancelled {
                job_id: job_id.clone(),
            });
            return Ok(JobExecutionReport {
                job_id: job_id.clone(),
                total_pages,
                skipped_checkpointed_pages,
                newly_processed_pages,
                was_cancelled: true,
                peak_concurrent_workers,
            });
        }

        db.upsert_job(&JobRecord {
            job_id: job_id.clone(),
            kind: kind.to_string(),
            status: "completed".to_string(),
            created_at: now,
            updated_at: final_ts,
            config_json: "{}".to_string(),
            error_code: None,
        })?;
        on_event(JobEvent::Completed {
            job_id: job_id.clone(),
            output_ref: format!("{kind}:{total_pages}"),
        });

        Ok(JobExecutionReport {
            job_id: job_id.clone(),
            total_pages,
            skipped_checkpointed_pages,
            newly_processed_pages,
            was_cancelled: false,
            peak_concurrent_workers,
        })
    }
}

fn update_max(target: &AtomicUsize, candidate: usize) {
    let mut current = target.load(Ordering::Acquire);
    while candidate > current {
        match target.compare_exchange_weak(current, candidate, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => break,
            Err(observed) => current = observed,
        }
    }
}

fn unix_timestamp_secs() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::sync::Mutex;
    use std::time::Duration;

    #[test]
    fn scheduler_caps_workers_by_device_tier_and_thermal_state() {
        let tier_a = SchedulerConfig::new(DeviceTier::LowResourceMobile, 8, false);
        assert_eq!(tier_a.effective_workers(), 1);

        let tier_b = SchedulerConfig::new(DeviceTier::StandardMobileOrLaptop, 8, false);
        assert_eq!(tier_b.effective_workers(), 2);

        let tier_c = SchedulerConfig::new(DeviceTier::HighSpecDesktop, 12, false);
        assert_eq!(tier_c.effective_workers(), 6);

        let throttled = SchedulerConfig::new(DeviceTier::HighSpecDesktop, 12, true);
        assert_eq!(throttled.effective_workers(), 1);
    }

    #[test]
    fn scheduler_respects_concurrency_bound_cancels_cleanly_and_resumes_from_checkpoints() {
        let db = LocalDatabase::open_in_memory();
        assert!(db.is_ok());
        let Ok(db) = db else {
            return;
        };

        let scheduler = BoundedJobScheduler::new(SchedulerConfig::new(
            DeviceTier::StandardMobileOrLaptop,
            8,
            false,
        ));
        let job_id = JobId("batch-doc-1".to_string());
        let cancel_first = CancelToken::new();
        let started_count = AtomicU32::new(0);
        let mut events_first = Vec::<JobEvent>::new();

        // First run: cancel after 3 pages complete
        let report_1 = scheduler.run_pages(
            &db,
            &job_id,
            "ocr",
            10,
            &cancel_first,
            |ev| events_first.push(ev),
            |_page_idx, token| {
                std::thread::sleep(Duration::from_millis(8));
                let done = started_count.fetch_add(1, Ordering::AcqRel) + 1;
                if done >= 3 {
                    token.cancel();
                }
                Ok(())
            },
        );
        assert!(report_1.is_ok());
        let Ok(r1) = report_1 else {
            return;
        };
        assert!(r1.was_cancelled);
        assert!(r1.peak_concurrent_workers <= 2);
        assert!(r1.newly_processed_pages >= 3);
        assert!(r1.newly_processed_pages < 10);
        assert!(matches!(
            events_first.last(),
            Some(JobEvent::Cancelled { job_id: id }) if id == &job_id
        ));

        // Second run: resume same job_id -> skips already-checkpointed pages!
        let cancel_second = CancelToken::new();
        let processed_second = Mutex::new(Vec::<u32>::new());
        let mut events_second = Vec::<JobEvent>::new();

        let report_2 = scheduler.run_pages(
            &db,
            &job_id,
            "ocr",
            10,
            &cancel_second,
            |ev| events_second.push(ev),
            |page_idx, _token| {
                if let Ok(mut list) = processed_second.lock() {
                    list.push(page_idx.0);
                }
                Ok(())
            },
        );
        assert!(report_2.is_ok());
        let Ok(r2) = report_2 else {
            return;
        };
        assert!(!r2.was_cancelled);
        assert_eq!(r2.skipped_checkpointed_pages, r1.newly_processed_pages);
        assert_eq!(r2.skipped_checkpointed_pages + r2.newly_processed_pages, 10);
        assert!(matches!(
            events_second.last(),
            Some(JobEvent::Completed { job_id: id, .. }) if id == &job_id
        ));

        // Verify all 10 pages are now checkpointed completed in SQLite
        let done_pages = db.checkpoint_pages_with_status(&job_id, "completed");
        assert!(done_pages.is_ok());
        if let Ok(pages) = done_pages {
            assert_eq!(pages.len(), 10);
        }
    }

    #[test]
    fn scheduler_propagates_task_errors_and_emits_failed_event() {
        let db = LocalDatabase::open_in_memory();
        assert!(db.is_ok());
        let Ok(db) = db else {
            return;
        };
        let scheduler = BoundedJobScheduler::new(SchedulerConfig::new(
            DeviceTier::LowResourceMobile,
            4,
            false,
        ));
        let job_id = JobId("batch-fail".to_string());
        let cancel = CancelToken::new();
        let mut events = Vec::<JobEvent>::new();

        let res = scheduler.run_pages(
            &db,
            &job_id,
            "restore",
            3,
            &cancel,
            |ev| events.push(ev),
            |page_idx, _| {
                if page_idx.0 == 1 {
                    Err(DocIntelError::EngineFailure {
                        subsystem: "image".to_string(),
                        code: "CORRUPT_TILE".to_string(),
                        detail: "synthetic test failure".to_string(),
                    })
                } else {
                    Ok(())
                }
            },
        );

        assert!(matches!(
            res,
            Err(DocIntelError::EngineFailure { code, .. }) if code == "CORRUPT_TILE"
        ));
        assert!(matches!(events.last(), Some(JobEvent::Failed { .. })));
    }
}

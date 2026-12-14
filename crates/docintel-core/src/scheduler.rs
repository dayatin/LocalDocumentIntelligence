//! Bounded-concurrency, cooperatively cancellable, checkpoint-resumable job scheduler (`REQ-ARCH-005`, `REQ-PERF-001`).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use docintel_storage::{JobRecord, LocalDatabase};
use docintel_types::{
    CancelToken, DeviceTier, DocIntelError, DocIntelResult, JobEvent, JobId, PageIndex,
};

use crate::power::{
    evaluate_power_thermal_policy, DevicePowerSnapshot, EpPowerMode, PowerAndThermalMonitor,
    ThermalState, ThrottlePolicyDecision,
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

/// Extended report returned by [`BoundedJobScheduler::run_pages_with_power_monitor`] detailing
/// dynamic thermal/memory-pressure backoff, cooldowns, and SQLite checkpoint-pause status (`REQ-PERF-001`, `REQ-PERF-004`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThermalJobExecutionReport {
    /// Core page-execution and checkpoint counters.
    pub base: JobExecutionReport,
    /// `true` when `ThermalState::Critical` paused the batch cleanly after persisting completed checkpoints.
    pub paused_for_critical_thermal: bool,
    /// `true` when critical RSS memory pressure (`>= 92%` of tier cap) paused dispatch cleanly before OOM.
    pub paused_for_memory_pressure: bool,
    /// Number of page dispatches executed while thermally, battery, or RSS-pressure throttled (`<= 1` active worker).
    pub thermal_throttle_events: u32,
    /// Cumulative inter-page cooldown milliseconds elapsed during backoff.
    pub total_cooldown_ms: u64,
    /// Peak concurrent workers observed specifically while throttled to single-worker mode.
    pub peak_workers_under_throttle: usize,
    /// Most recent thermal/battery/RSS policy evaluated during the run.
    pub final_policy: ThrottlePolicyDecision,
}

struct NominalStaticMonitor;

impl PowerAndThermalMonitor for NominalStaticMonitor {
    fn sample(&self) -> DevicePowerSnapshot {
        DevicePowerSnapshot::default()
    }
}

struct DynamicPermitGate {
    state: Mutex<(usize, usize)>,
    cv: Condvar,
}

impl DynamicPermitGate {
    fn new(initial_limit: usize) -> Self {
        Self {
            state: Mutex::new((0, initial_limit.max(1))),
            cv: Condvar::new(),
        }
    }

    fn set_limit(&self, new_limit: usize) {
        if let Ok(mut guard) = self.state.lock() {
            let clamped = new_limit.max(1);
            if guard.1 != clamped {
                guard.1 = clamped;
                self.cv.notify_all();
            }
        }
    }

    fn acquire(&self, cancel: &CancelToken, abort: &AtomicBool) -> Option<usize> {
        let mut guard = self.state.lock().ok()?;
        while guard.0 >= guard.1 {
            if cancel.is_cancelled() || abort.load(Ordering::Acquire) {
                return None;
            }
            let wait_res = self.cv.wait_timeout(guard, Duration::from_millis(20));
            match wait_res {
                Ok((g, _)) => guard = g,
                Err(_) => return None,
            }
        }
        if cancel.is_cancelled() || abort.load(Ordering::Acquire) {
            return None;
        }
        guard.0 += 1;
        Some(guard.0)
    }

    fn release(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.0 = guard.0.saturating_sub(1);
            self.cv.notify_all();
        }
    }

    fn wake_all(&self) {
        self.cv.notify_all();
    }
}

struct GateGuard<'a>(&'a DynamicPermitGate);

impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

fn persist_job_status(
    db: &LocalDatabase,
    job_id: &JobId,
    kind: &str,
    status: &str,
    created_at: i64,
    updated_at: i64,
    error_code: Option<String>,
) -> DocIntelResult<()> {
    db.upsert_job(&JobRecord {
        job_id: job_id.clone(),
        kind: kind.to_string(),
        status: status.to_string(),
        created_at,
        updated_at,
        config_json: "{}".to_string(),
        error_code,
    })
}

fn sleep_interruptible(duration: Duration, cancel: &CancelToken, abort: &AtomicBool) -> u64 {
    if duration.is_zero() {
        return 0;
    }
    let start = std::time::Instant::now();
    let slice = Duration::from_millis(10);
    while start.elapsed() < duration {
        if cancel.is_cancelled() || abort.load(Ordering::Acquire) {
            break;
        }
        let remaining = duration.saturating_sub(start.elapsed());
        std::thread::sleep(remaining.min(slice));
    }
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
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
        on_event: E,
        page_task: F,
    ) -> DocIntelResult<JobExecutionReport>
    where
        F: Fn(PageIndex, &CancelToken) -> DocIntelResult<()> + Send + Sync,
        E: FnMut(JobEvent),
    {
        let monitor = NominalStaticMonitor;
        let report = self.execute_pages_internal(
            db,
            job_id,
            kind,
            total_pages,
            cancel,
            &monitor,
            None,
            on_event,
            page_task,
        )?;
        Ok(report.base)
    }

    /// Executes a multi-page job with dynamic battery/thermal polling between pages:
    /// - Under `ThermalState::Serious` or low battery (`< 20%` unplugged), clamps concurrency to `1`
    ///   and sleeps `inter_page_cooldown` (default `50 ms`, overridable for tight test harnesses).
    /// - Under `ThermalState::Critical`, stops claiming new pages immediately, persists all completed
    ///   page checkpoints to SQLite, marks the job `"paused_thermal"`, emits `JobEvent::Warning`,
    ///   and returns cleanly for checkpointed resume once thermals recover (`REQ-PERF-004`).
    #[allow(clippy::too_many_arguments)]
    pub fn run_pages_with_power_monitor<M, F, E>(
        &self,
        db: &LocalDatabase,
        job_id: &JobId,
        kind: &str,
        total_pages: u32,
        cancel: &CancelToken,
        power_monitor: &M,
        cooldown_override: Option<Duration>,
        on_event: E,
        page_task: F,
    ) -> DocIntelResult<ThermalJobExecutionReport>
    where
        M: PowerAndThermalMonitor + Sync,
        F: Fn(PageIndex, &CancelToken) -> DocIntelResult<()> + Send + Sync,
        E: FnMut(JobEvent),
    {
        self.execute_pages_internal(
            db,
            job_id,
            kind,
            total_pages,
            cancel,
            power_monitor,
            cooldown_override,
            on_event,
            page_task,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_pages_internal<M, F, E>(
        &self,
        db: &LocalDatabase,
        job_id: &JobId,
        kind: &str,
        total_pages: u32,
        cancel: &CancelToken,
        power_monitor: &M,
        cooldown_override: Option<Duration>,
        mut on_event: E,
        page_task: F,
    ) -> DocIntelResult<ThermalJobExecutionReport>
    where
        M: PowerAndThermalMonitor + Sync,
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
        persist_job_status(db, job_id, kind, "running", now, now, None)?;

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

        let initial_policy = evaluate_power_thermal_policy(
            &power_monitor.sample(),
            self.config.tier,
            self.config.logical_cores,
            None,
        );

        if (initial_policy.should_pause_for_critical_thermal
            || initial_policy.should_pause_for_memory_pressure)
            && !pending_pages.is_empty()
        {
            let pause_ts = unix_timestamp_secs();
            let (db_status, warn_code) = if initial_policy.should_pause_for_critical_thermal {
                ("paused_thermal", "THERMAL_CRITICAL_CHECKPOINT_PAUSE")
            } else {
                ("paused_memory", "MEMORY_PRESSURE_CHECKPOINT_PAUSE")
            };
            persist_job_status(db, job_id, kind, db_status, now, pause_ts, None)?;
            on_event(JobEvent::Warning {
                job_id: job_id.clone(),
                code: warn_code.to_owned(),
                page_index: None,
            });
            return Ok(ThermalJobExecutionReport {
                base: JobExecutionReport {
                    job_id: job_id.clone(),
                    total_pages,
                    skipped_checkpointed_pages,
                    newly_processed_pages: 0,
                    was_cancelled: false,
                    peak_concurrent_workers: 0,
                },
                paused_for_critical_thermal: initial_policy.should_pause_for_critical_thermal,
                paused_for_memory_pressure: initial_policy.should_pause_for_memory_pressure,
                thermal_throttle_events: 1,
                total_cooldown_ms: 0,
                peak_workers_under_throttle: 0,
                final_policy: initial_policy,
            });
        }

        let mut completed_count = skipped_checkpointed_pages;
        let mut newly_processed_pages = 0_u32;
        let next_idx = AtomicUsize::new(0);
        let active_tasks = AtomicUsize::new(0);
        let peak_workers = AtomicUsize::new(0);
        let peak_throttled_workers = AtomicUsize::new(0);
        let throttle_events = AtomicU32::new(0);
        let cooldown_ms_total = AtomicU64::new(0);
        let throttle_warning_emitted = AtomicBool::new(false);
        let stop_flag = AtomicBool::new(false);
        let paused_for_critical_thermal = AtomicBool::new(false);
        let paused_for_memory_pressure = AtomicBool::new(false);

        let config_worker_cap = self.config.effective_workers().max(1);
        let spawn_workers = config_worker_cap.min(pending_pages.len().max(1));
        let initial_gate_limit = config_worker_cap.min(initial_policy.max_workers).max(1);
        let gate = DynamicPermitGate::new(initial_gate_limit);

        if initial_policy.ep_power_mode == EpPowerMode::MinimumPower {
            throttle_warning_emitted.store(true, Ordering::Release);
            on_event(JobEvent::Warning {
                job_id: job_id.clone(),
                code: "THERMAL_OR_BATTERY_THROTTLED".to_owned(),
                page_index: None,
            });
        }

        enum WorkerMsg {
            PageDone(PageIndex, DocIntelResult<()>),
            ThermalWarning(&'static str),
        }

        let mut first_error: Option<DocIntelError> = None;

        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel::<WorkerMsg>();

            for _ in 0..spawn_workers {
                let worker_tx = tx.clone();
                let next_idx_ref = &next_idx;
                let active_ref = &active_tasks;
                let peak_ref = &peak_workers;
                let peak_throttled_ref = &peak_throttled_workers;
                let throttle_cnt_ref = &throttle_events;
                let cooldown_ref = &cooldown_ms_total;
                let warn_emitted_ref = &throttle_warning_emitted;
                let stop_ref = &stop_flag;
                let crit_thermal_ref = &paused_for_critical_thermal;
                let crit_mem_ref = &paused_for_memory_pressure;
                let pages_ref = &pending_pages;
                let task_ref = &page_task;
                let gate_ref = &gate;
                let cfg = self.config;

                scope.spawn(move || loop {
                    if cancel.is_cancelled() || stop_ref.load(Ordering::Acquire) {
                        break;
                    }

                    let Some(permit_occupancy) = gate_ref.acquire(cancel, stop_ref) else {
                        break;
                    };
                    let _guard = GateGuard(gate_ref);

                    let policy = evaluate_power_thermal_policy(
                        &power_monitor.sample(),
                        cfg.tier,
                        cfg.logical_cores,
                        None,
                    );
                    let dynamic_limit = cfg.effective_workers().min(policy.max_workers).max(1);
                    gate_ref.set_limit(dynamic_limit);

                    if policy.should_pause_for_critical_thermal
                        || policy.should_pause_for_memory_pressure
                    {
                        if policy.should_pause_for_critical_thermal {
                            crit_thermal_ref.store(true, Ordering::Release);
                        }
                        if policy.should_pause_for_memory_pressure {
                            crit_mem_ref.store(true, Ordering::Release);
                        }
                        stop_ref.store(true, Ordering::Release);
                        gate_ref.wake_all();
                        let warn_code = if policy.should_pause_for_critical_thermal {
                            "THERMAL_CRITICAL_CHECKPOINT_PAUSE"
                        } else {
                            "MEMORY_PRESSURE_CHECKPOINT_PAUSE"
                        };
                        let _ = worker_tx.send(WorkerMsg::ThermalWarning(warn_code));
                        break;
                    }

                    // If concurrency limit shrank while other threads are still draining their active page,
                    // yield our slot cleanly until `active_tasks` drops below `dynamic_limit`.
                    if permit_occupancy > dynamic_limit {
                        drop(_guard);
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }

                    let is_throttled = policy.ep_power_mode == EpPowerMode::MinimumPower
                        || policy.thermal_state >= ThermalState::Fair;
                    if policy.ep_power_mode == EpPowerMode::MinimumPower {
                        throttle_cnt_ref.fetch_add(1, Ordering::AcqRel);
                        if !warn_emitted_ref.swap(true, Ordering::AcqRel) {
                            let _ = worker_tx
                                .send(WorkerMsg::ThermalWarning("THERMAL_OR_BATTERY_THROTTLED"));
                        }
                    }

                    let cursor = next_idx_ref.fetch_add(1, Ordering::AcqRel);
                    let Some(&page_idx) = pages_ref.get(cursor) else {
                        break;
                    };

                    if cursor > 0 && policy.inter_page_cooldown > Duration::ZERO {
                        let effective_cd = cooldown_override.unwrap_or(policy.inter_page_cooldown);
                        let waited_ms = sleep_interruptible(effective_cd, cancel, stop_ref);
                        cooldown_ref.fetch_add(waited_ms, Ordering::AcqRel);
                    }

                    if cancel.is_cancelled() || stop_ref.load(Ordering::Acquire) {
                        break;
                    }

                    let current_active = active_ref.fetch_add(1, Ordering::AcqRel) + 1;
                    update_max(peak_ref, current_active);
                    if is_throttled && policy.ep_power_mode == EpPowerMode::MinimumPower {
                        update_max(peak_throttled_ref, current_active);
                    }

                    let task_res = task_ref(page_idx, cancel);
                    active_ref.fetch_sub(1, Ordering::AcqRel);

                    if let Err(ref err) = task_res {
                        if !err.is_cancelled() {
                            stop_ref.store(true, Ordering::Release);
                            gate_ref.wake_all();
                        }
                    }

                    if worker_tx
                        .send(WorkerMsg::PageDone(page_idx, task_res))
                        .is_err()
                    {
                        break;
                    }
                });
            }
            drop(tx);

            for msg in rx {
                match msg {
                    WorkerMsg::ThermalWarning(code) => {
                        on_event(JobEvent::Warning {
                            job_id: job_id.clone(),
                            code: code.to_string(),
                            page_index: None,
                        });
                    }
                    WorkerMsg::PageDone(page_idx, Ok(())) => {
                        let ts = unix_timestamp_secs();
                        if let Err(cp_err) =
                            db.record_page_checkpoint(job_id, page_idx, "completed", ts)
                        {
                            stop_flag.store(true, Ordering::Release);
                            gate.wake_all();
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
                    WorkerMsg::PageDone(_, Err(err)) if err.is_cancelled() => {}
                    WorkerMsg::PageDone(_, Err(err)) => {
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                }
            }
        });

        let final_policy = evaluate_power_thermal_policy(
            &power_monitor.sample(),
            self.config.tier,
            self.config.logical_cores,
            None,
        );
        let peak_concurrent_workers = peak_workers.load(Ordering::Acquire);
        let peak_workers_under_throttle = peak_throttled_workers.load(Ordering::Acquire);
        let thermal_throttle_events = throttle_events.load(Ordering::Acquire);
        let total_cooldown_ms = cooldown_ms_total.load(Ordering::Acquire);
        let paused_crit_thermal = paused_for_critical_thermal.load(Ordering::Acquire);
        let paused_crit_mem = paused_for_memory_pressure.load(Ordering::Acquire);
        let final_ts = unix_timestamp_secs();

        if let Some(err) = first_error {
            let _ = persist_job_status(
                db,
                job_id,
                kind,
                "failed",
                now,
                final_ts,
                Some("JOB_FAILED".to_string()),
            );
            on_event(JobEvent::Failed {
                job_id: job_id.clone(),
                error: err.clone(),
            });
            return Err(err);
        }

        if cancel.is_cancelled() {
            persist_job_status(db, job_id, kind, "cancelled", now, final_ts, None)?;
            on_event(JobEvent::Cancelled {
                job_id: job_id.clone(),
            });
            return Ok(ThermalJobExecutionReport {
                base: JobExecutionReport {
                    job_id: job_id.clone(),
                    total_pages,
                    skipped_checkpointed_pages,
                    newly_processed_pages,
                    was_cancelled: true,
                    peak_concurrent_workers,
                },
                paused_for_critical_thermal: false,
                paused_for_memory_pressure: false,
                thermal_throttle_events,
                total_cooldown_ms,
                peak_workers_under_throttle,
                final_policy,
            });
        }

        if (paused_crit_thermal || paused_crit_mem) && completed_count < total_pages {
            let db_status = if paused_crit_thermal {
                "paused_thermal"
            } else {
                "paused_memory"
            };
            persist_job_status(db, job_id, kind, db_status, now, final_ts, None)?;
            return Ok(ThermalJobExecutionReport {
                base: JobExecutionReport {
                    job_id: job_id.clone(),
                    total_pages,
                    skipped_checkpointed_pages,
                    newly_processed_pages,
                    was_cancelled: false,
                    peak_concurrent_workers,
                },
                paused_for_critical_thermal: paused_crit_thermal,
                paused_for_memory_pressure: paused_crit_mem,
                thermal_throttle_events,
                total_cooldown_ms,
                peak_workers_under_throttle,
                final_policy,
            });
        }

        persist_job_status(db, job_id, kind, "completed", now, final_ts, None)?;
        on_event(JobEvent::Completed {
            job_id: job_id.clone(),
            output_ref: format!("{kind}:{total_pages}"),
        });

        Ok(ThermalJobExecutionReport {
            base: JobExecutionReport {
                job_id: job_id.clone(),
                total_pages,
                skipped_checkpointed_pages,
                newly_processed_pages,
                was_cancelled: false,
                peak_concurrent_workers,
            },
            paused_for_critical_thermal: false,
            paused_for_memory_pressure: false,
            thermal_throttle_events,
            total_cooldown_ms,
            peak_workers_under_throttle,
            final_policy,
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

    #[test]
    fn simulated_thermal_escalation_throttles_workers_adds_cooldown_pauses_at_checkpoint_and_resumes(
    ) -> DocIntelResult<()> {
        use crate::power::{BatteryStatus, SimulatedPowerMonitor};

        let db = LocalDatabase::open_in_memory()?;
        let scheduler =
            BoundedJobScheduler::new(SchedulerConfig::new(DeviceTier::HighSpecDesktop, 12, false));
        let job_id = JobId("thermal-stress-16p".to_string());
        let cancel = CancelToken::new();

        // Start Nominal (up to 6 parallel workers) -> at page 2 switch to Serious (caps to 1 worker + cooldown) -> after 8 pages switch to Critical (checkpoint pause)
        let monitor = SimulatedPowerMonitor::new(DevicePowerSnapshot::default());
        let executed_order = Mutex::new(Vec::<u32>::new());
        let count_phase1 = AtomicU32::new(0);
        let mut events_phase1 = Vec::<JobEvent>::new();

        let rep1 = scheduler.run_pages_with_power_monitor(
            &db,
            &job_id,
            "ocr_batch",
            16,
            &cancel,
            &monitor,
            Some(Duration::from_millis(20)),
            |ev| events_phase1.push(ev),
            |page_idx, _token| {
                std::thread::sleep(Duration::from_millis(6));
                if let Ok(mut list) = executed_order.lock() {
                    list.push(page_idx.0);
                }
                let n = count_phase1.fetch_add(1, Ordering::AcqRel) + 1;
                if n == 2 {
                    monitor.set_thermal_state(ThermalState::Serious, Some(86.0));
                } else if n >= 8 {
                    monitor.set_thermal_state(ThermalState::Critical, Some(97.0));
                }
                Ok(())
            },
        )?;

        assert!(rep1.paused_for_critical_thermal);
        assert!(!rep1.base.was_cancelled);
        assert!(rep1.base.newly_processed_pages >= 8);
        assert!(rep1.base.newly_processed_pages < 16);
        assert!(rep1.thermal_throttle_events >= 1);
        assert!(rep1.total_cooldown_ms >= 20);
        assert_eq!(rep1.peak_workers_under_throttle, 1);
        assert_eq!(rep1.final_policy.thermal_state, ThermalState::Critical);
        assert_eq!(db.job_status(&job_id)?.as_deref(), Some("paused_thermal"));
        assert!(events_phase1.iter().any(|ev| matches!(
            ev,
            JobEvent::Warning { code, .. } if code == "THERMAL_CRITICAL_CHECKPOINT_PAUSE"
        )));

        // Calling again while still Critical refuses to run more pages and keeps pause state intact
        let rep_still_crit = scheduler.run_pages_with_power_monitor(
            &db,
            &job_id,
            "ocr_batch",
            16,
            &cancel,
            &monitor,
            None,
            |_| {},
            |_page_idx, _| {
                Err(DocIntelError::invalid_input(
                    "UNEXPECTED",
                    "must stay paused",
                ))
            },
        )?;
        assert!(rep_still_crit.paused_for_critical_thermal);
        assert_eq!(rep_still_crit.base.newly_processed_pages, 0);
        assert_eq!(
            rep_still_crit.base.skipped_checkpointed_pages,
            rep1.base.newly_processed_pages
        );

        // Recover thermals under low-battery (<20%, unplugged): resumes at SQLite checkpoint with max 1 worker & Tiny model pref
        monitor.set_snapshot(DevicePowerSnapshot {
            thermal_state: ThermalState::Nominal,
            max_temp_celsius: Some(58.0),
            battery: BatteryStatus {
                charge_percent: Some(15),
                on_ac_power: Some(false),
                power_saver_enabled: Some(false),
                os_probe_verified: true,
            },
            ..DevicePowerSnapshot::default()
        });
        let mut events_resume = Vec::<JobEvent>::new();
        let rep_resumed = scheduler.run_pages_with_power_monitor(
            &db,
            &job_id,
            "ocr_batch",
            16,
            &cancel,
            &monitor,
            Some(Duration::from_millis(10)),
            |ev| events_resume.push(ev),
            |page_idx, _token| {
                if let Ok(mut list) = executed_order.lock() {
                    list.push(page_idx.0);
                }
                Ok(())
            },
        )?;

        assert!(!rep_resumed.paused_for_critical_thermal);
        assert_eq!(
            rep_resumed.base.skipped_checkpointed_pages + rep_resumed.base.newly_processed_pages,
            16
        );
        assert_eq!(rep_resumed.peak_workers_under_throttle, 1);
        assert_eq!(
            rep_resumed.final_policy.preferred_model_tier,
            docintel_ai::ModelTierPref::Tiny
        );
        assert_eq!(db.job_status(&job_id)?.as_deref(), Some("completed"));
        assert!(matches!(
            events_resume.last(),
            Some(JobEvent::Completed { .. })
        ));

        // Verify exact page coverage 0..16 with zero duplicates and zero gaps across pause/resume
        let mut all_pages = executed_order.lock().map(|g| g.clone()).unwrap_or_default();
        all_pages.sort_unstable();
        assert_eq!(all_pages, (0..16).collect::<Vec<u32>>());
        Ok(())
    }

    #[test]
    fn stress_test_120_page_concurrent_job_under_tier_a_and_memory_pressure_backoff(
    ) -> DocIntelResult<()> {
        use crate::power::{sample_process_rss_bytes, MemoryPressureLevel, SimulatedPowerMonitor};

        let db = LocalDatabase::open_in_memory()?;
        let scheduler = BoundedJobScheduler::new(SchedulerConfig::new(
            DeviceTier::StandardMobileOrLaptop,
            8,
            false,
        ));
        let job_id = JobId("stress-120p-mem".to_string());
        let cancel = CancelToken::new();

        // Start Normal RSS -> at page 20 simulate Elevated RSS (700 MB >= 75% of 900 MB) -> at page 50 simulate Critical RSS (850 MB >= 92%)
        let monitor = SimulatedPowerMonitor::new(DevicePowerSnapshot {
            process_rss_bytes: Some(256 * 1024 * 1024),
            ..DevicePowerSnapshot::default()
        });
        let completed_pages = Mutex::new(Vec::<u32>::new());
        let counter = AtomicU32::new(0);
        let mut events_1 = Vec::<JobEvent>::new();

        let rep1 = scheduler.run_pages_with_power_monitor(
            &db,
            &job_id,
            "batch_stress",
            120,
            &cancel,
            &monitor,
            Some(Duration::from_millis(2)),
            |ev| events_1.push(ev),
            |page_idx, _token| {
                if let Ok(mut list) = completed_pages.lock() {
                    list.push(page_idx.0);
                }
                let n = counter.fetch_add(1, Ordering::AcqRel) + 1;
                if n == 20 {
                    monitor.set_process_rss_mb(Some(700));
                } else if n >= 50 {
                    monitor.set_process_rss_mb(Some(850));
                }
                Ok(())
            },
        )?;

        assert!(rep1.paused_for_memory_pressure);
        assert!(!rep1.paused_for_critical_thermal);
        assert!(rep1.base.newly_processed_pages >= 50);
        assert!(rep1.base.newly_processed_pages < 120);
        assert_eq!(rep1.peak_workers_under_throttle, 1);
        assert_eq!(
            rep1.final_policy.memory_pressure,
            MemoryPressureLevel::Critical
        );
        assert_eq!(db.job_status(&job_id)?.as_deref(), Some("paused_memory"));
        assert!(events_1.iter().any(|ev| matches!(
            ev,
            JobEvent::Warning { code, .. } if code == "MEMORY_PRESSURE_CHECKPOINT_PAUSE"
        )));

        // Memory pressure clears: checkpoint resume finishes all remaining pages cleanly up to 120
        monitor.set_process_rss_mb(Some(300));
        let rep2 = scheduler.run_pages_with_power_monitor(
            &db,
            &job_id,
            "batch_stress",
            120,
            &cancel,
            &monitor,
            None,
            |_| {},
            |page_idx, _token| {
                if let Ok(mut list) = completed_pages.lock() {
                    list.push(page_idx.0);
                }
                Ok(())
            },
        )?;

        assert!(!rep2.paused_for_memory_pressure);
        assert_eq!(
            rep2.base.skipped_checkpointed_pages + rep2.base.newly_processed_pages,
            120
        );
        assert_eq!(db.job_status(&job_id)?.as_deref(), Some("completed"));

        let mut all_pages = completed_pages
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        all_pages.sort_unstable();
        assert_eq!(all_pages, (0..120).collect::<Vec<u32>>());

        if let Some(live_rss) = sample_process_rss_bytes() {
            let live_rss_mb = live_rss as f64 / (1024.0 * 1024.0);
            assert!(
                live_rss_mb < 450.0,
                "live RSS {live_rss_mb:.2} MB exceeded Tier A 450 MB budget"
            );
        }
        Ok(())
    }
}

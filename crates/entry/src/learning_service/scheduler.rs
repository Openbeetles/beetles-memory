use super::*;

pub(super) struct WakeState {
    generation: Mutex<u64>,
    changed: Condvar,
}

impl WakeState {
    pub(super) fn new() -> Self {
        Self {
            generation: Mutex::new(0),
            changed: Condvar::new(),
        }
    }

    pub(super) fn notify(&self) {
        let mut generation = self.generation.lock().expect("learning wake lock");
        *generation = generation.wrapping_add(1);
        self.changed.notify_one();
    }

    fn wait_until(&self, observed: &mut u64, deadline: Option<Instant>) {
        let generation = self.generation.lock().expect("learning wake lock");
        let unchanged = |current: &mut u64| *current == *observed;
        let current = match deadline {
            Some(deadline) => {
                self.changed
                    .wait_timeout_while(
                        generation,
                        deadline.saturating_duration_since(Instant::now()),
                        unchanged,
                    )
                    .expect("learning wake wait")
                    .0
            }
            None => self
                .changed
                .wait_while(generation, unchanged)
                .expect("learning wake wait"),
        };
        *observed = *current;
    }
}

/// Only the worker sets a deadline. A producer clears it even if discovery is in flight.
pub(super) struct AttachmentSchedule {
    next: Mutex<Option<Instant>>,
    wake: Arc<WakeState>,
}

impl AttachmentSchedule {
    pub(super) fn attach(runtime: &MemoryRuntime, wake: &Arc<WakeState>) -> Arc<Self> {
        let schedule = Arc::new(Self {
            next: Mutex::new(None),
            wake: Arc::clone(wake),
        });
        runtime.register_learning_wake_sink(schedule.clone());
        schedule
    }

    pub(super) fn invalidate(&self) {
        *self.next.lock().expect("learning deadline lock") = None;
    }

    fn run_if_due(&self, fallback: Duration, run: impl FnOnce() -> MemoryLearningWake) -> Instant {
        let started = Instant::now();
        {
            let mut next = self.next.lock().expect("learning deadline lock");
            if let Some(deadline) = *next {
                if deadline > started {
                    return deadline;
                }
            }
            *next = Some(started);
        }
        let directive = run();
        let now = Instant::now();
        let delay = match directive {
            MemoryLearningWake::Immediately => Duration::ZERO,
            MemoryLearningWake::After(duration) => duration.min(fallback),
            MemoryLearningWake::OnNotification => fallback,
        };
        let mut next = self.next.lock().expect("learning deadline lock");
        // A notification received during the cycle still owns the next wake.
        if next.is_none() {
            return now;
        }
        let deadline = now + delay;
        *next = Some(deadline);
        deadline
    }
}

impl MemoryLearningWakeSink for AttachmentSchedule {
    fn wake(&self) {
        self.invalidate();
        self.wake.notify();
    }
}

pub(super) fn service_loop(inner: Arc<ServiceInner>) {
    let fallback = Duration::from_millis(inner.limits.reconciliation_interval_ms);
    let mut generation = 0;
    while !inner.stop.load(Ordering::Acquire) {
        let attachments = inner
            .attachments
            .lock()
            .expect("learning attachments lock")
            .clone();
        let mut next = None;
        for attachment in attachments {
            if inner.stop.load(Ordering::Acquire) {
                break;
            }
            let deadline = attachment
                .schedule
                .run_if_due(fallback, || run_attachment_cycle(&inner, &attachment));
            next = Some(next.map_or(deadline, |earlier: Instant| earlier.min(deadline)));
        }
        if !inner.stop.load(Ordering::Acquire) {
            inner.wake.wait_until(&mut generation, next);
        }
    }
    let mut report = inner.report.lock().expect("learning service report lock");
    report.state = "stopped".to_string();
    report.reason = "shutdown_complete".to_string();
    drop(report);
    let _done = inner.done_lock.lock().expect("learning service done lock");
    inner.done.store(true, Ordering::Release);
    inner.done_signal.notify_all();
}

fn run_attachment_cycle(
    inner: &Arc<ServiceInner>,
    attachment: &AttachedRuntime,
) -> MemoryLearningWake {
    if !attachment.active.load(Ordering::Acquire) {
        return MemoryLearningWake::OnNotification;
    }
    let sequence = inner.worker_sequence.fetch_add(1, Ordering::AcqRel);
    let mut port = OfficialLearningExecutionPort {
        credential_resolver: Arc::clone(&inner.credential_resolver),
        http_client_factory: inner.http_client_factory.clone(),
        stop: Arc::clone(&inner.stop),
        attachment_active: Arc::clone(&attachment.active),
    };
    let outcome = attachment.engine.run_due_cycle(
        MemoryLearningCycleRequest {
            lease_owner: format!("memory-learning-service:{sequence}"),
            lease_duration_secs: inner.limits.lease_duration_secs,
        },
        &mut port,
    );
    let mut next_wake = match &outcome {
        Ok(cycle) => cycle.next_wake,
        Err(_) => MemoryLearningWake::OnNotification,
    };
    let outcome = outcome.map(|cycle| cycle.outcome);
    if inner.limits.idle_autonomy_tick_enabled
        && matches!(
            outcome.as_deref(),
            Ok(MemoryLearningCycleOutcome::Idle { .. })
        )
    {
        if let Some(idle_wake) = super::run_idle_autonomy_tick_if_due(inner, attachment) {
            next_wake = match (next_wake, idle_wake) {
                (MemoryLearningWake::Immediately, _) | (_, MemoryLearningWake::Immediately) => {
                    MemoryLearningWake::Immediately
                }
                (MemoryLearningWake::After(a), MemoryLearningWake::After(b)) => {
                    MemoryLearningWake::After(a.min(b))
                }
                (MemoryLearningWake::OnNotification, other)
                | (other, MemoryLearningWake::OnNotification) => other,
            };
        }
    }
    let mut service_report = inner.report.lock().expect("learning service report lock");
    service_report.cycles = service_report.cycles.saturating_add(1);
    let mut attachment_report = attachment
        .report
        .lock()
        .expect("learning attachment report lock");
    attachment_report.reconciliation = match outcome.as_deref() {
        Ok(MemoryLearningCycleOutcome::ProceduralReconciliation(_)) => true,
        Ok(
            MemoryLearningCycleOutcome::ProceduralBlocked(report)
            | MemoryLearningCycleOutcome::ProceduralRetrying(report)
            | MemoryLearningCycleOutcome::ProceduralFailed(report),
        ) => matches!(
            report.job.work,
            bm_sdk::ProceduralLearningWorkV1::Reconcile { .. }
        ),
        _ => false,
    };
    match outcome.map(|outcome| *outcome) {
        Ok(MemoryLearningCycleOutcome::Idle { reason }) => {
            attachment_report.state = "idle".to_string();
            attachment_report.reason = reason;
        }
        Ok(MemoryLearningCycleOutcome::Completed(report)) => {
            service_report.completed_jobs = service_report.completed_jobs.saturating_add(1);
            service_report.reason = "governance_job_succeeded".to_string();
            attachment_report.state = "idle".to_string();
            attachment_report.last_job_id = Some(report.job.job_id);
            attachment_report.reason = "governance_job_succeeded".to_string();
        }
        Ok(MemoryLearningCycleOutcome::Retrying(report)) => {
            service_report.retrying_jobs = service_report.retrying_jobs.saturating_add(1);
            service_report.reason = report.reason.clone();
            attachment_report.state = "retrying".to_string();
            attachment_report.last_job_id = Some(report.job.job_id);
            attachment_report.reason = report.reason;
        }
        Ok(MemoryLearningCycleOutcome::Blocked(report)) => {
            let changed = attachment_report.state != "blocked"
                || attachment_report.last_job_id.as_deref() != Some(&report.job.job_id);
            if changed {
                service_report.blocked_jobs = service_report.blocked_jobs.saturating_add(1);
            }
            service_report.reason = report.reason.clone();
            attachment_report.state = "blocked".to_string();
            attachment_report.last_job_id = Some(report.job.job_id);
            attachment_report.reason = report.reason;
        }
        Ok(MemoryLearningCycleOutcome::Cancelled(report)) => {
            service_report.cancelled_jobs = service_report.cancelled_jobs.saturating_add(1);
            service_report.reason = report.reason.clone();
            attachment_report.state = "cancelled".to_string();
            attachment_report.last_job_id = Some(report.job.job_id);
            attachment_report.reason = report.reason;
        }
        Ok(MemoryLearningCycleOutcome::Failed(report)) => {
            service_report.failed_jobs = service_report.failed_jobs.saturating_add(1);
            service_report.reason = report.reason.clone();
            attachment_report.state = "failed".to_string();
            attachment_report.last_job_id = Some(report.job.job_id);
            attachment_report.reason = report.reason;
        }
        Ok(MemoryLearningCycleOutcome::ProceduralCompleted(report)) => {
            service_report.completed_jobs = service_report.completed_jobs.saturating_add(1);
            service_report.reason = "procedural_feedback_job_succeeded".to_string();
            attachment_report.state = "idle".to_string();
            attachment_report.last_job_id = Some(report.job.job_id);
            attachment_report.reason = "procedural_feedback_job_succeeded".to_string();
        }
        Ok(MemoryLearningCycleOutcome::ProceduralReconciliation(report)) => {
            let reason = if report.completed {
                service_report.completed_jobs = service_report.completed_jobs.saturating_add(1);
                "procedural_reconciliation_succeeded"
            } else {
                "procedural_reconciliation_page_committed"
            };
            service_report.reason = reason.to_string();
            attachment_report.state = if report.completed {
                "idle"
            } else {
                "reconciling"
            }
            .to_string();
            attachment_report.last_job_id = Some(report.job.job_id);
            attachment_report.reason = reason.to_string();
        }
        Ok(MemoryLearningCycleOutcome::ProceduralRetrying(report)) => {
            service_report.retrying_jobs = service_report.retrying_jobs.saturating_add(1);
            service_report.reason = report.reason.clone();
            attachment_report.state = "retrying".to_string();
            attachment_report.last_job_id = Some(report.job.job_id);
            attachment_report.reason = report.reason;
        }
        Ok(MemoryLearningCycleOutcome::ProceduralBlocked(report)) => {
            if attachment_report.state != "blocked_capacity"
                || attachment_report.last_job_id.as_deref() != Some(&report.job.job_id)
            {
                service_report.blocked_jobs = service_report.blocked_jobs.saturating_add(1);
            }
            service_report.reason = report.reason.clone();
            attachment_report.state = "blocked_capacity".to_string();
            attachment_report.last_job_id = Some(report.job.job_id);
            attachment_report.reason = report.reason;
        }
        Ok(MemoryLearningCycleOutcome::ProceduralFailed(report)) => {
            service_report.failed_jobs = service_report.failed_jobs.saturating_add(1);
            service_report.reason = report.reason.clone();
            attachment_report.state = "failed".to_string();
            attachment_report.last_job_id = Some(report.job.job_id);
            attachment_report.reason = report.reason;
        }
        Ok(MemoryLearningCycleOutcome::Yielded(report)) => {
            let reason = match report.reason {
                bm_sdk::CooperativeYieldReason::ForegroundTurnActive => {
                    "yielded:foreground_turn_active"
                }
                bm_sdk::CooperativeYieldReason::ResourcePressure => "yielded:resource_pressure",
                bm_sdk::CooperativeYieldReason::HostRequestedDeferral => {
                    "yielded:host_requested_deferral"
                }
            };
            service_report.reason = reason.to_string();
            attachment_report.state = "yielded".to_string();
            attachment_report.last_job_id = Some(report.job.job_id);
            attachment_report.reason = reason.to_string();
        }
        Err(error) => {
            service_report.reason = format!("learning_cycle_failed:{}", error.stage());
            attachment_report.state = "retrying".to_string();
            attachment_report.reason = service_report.reason.clone();
        }
    }
    next_wake
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_during_discovery_preempts_the_returned_deadline() {
        let schedule = AttachmentSchedule {
            next: Mutex::new(None),
            wake: Arc::new(WakeState::new()),
        };
        let fallback = Duration::from_secs(60);
        let next = schedule.run_if_due(fallback, || {
            schedule.wake();
            MemoryLearningWake::After(Duration::from_secs(15))
        });
        assert!(next <= Instant::now());
        let next = schedule.run_if_due(fallback, || MemoryLearningWake::OnNotification);
        assert!(next > Instant::now());
        assert_eq!(
            schedule.run_if_due(fallback, || panic!("idle queue was scanned")),
            next
        );
    }
}

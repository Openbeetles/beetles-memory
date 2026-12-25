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
        let mut generation = lock_recover(&self.generation);
        *generation = generation.wrapping_add(1);
        self.changed.notify_one();
    }

    fn wait_until(&self, observed: &mut u64, deadline: Option<Instant>) {
        let generation = lock_recover(&self.generation);
        let unchanged = |current: &mut u64| *current == *observed;
        let current = match deadline {
            Some(deadline) => {
                wait_timeout_recover(self.changed.wait_timeout_while(
                    generation,
                    deadline.saturating_duration_since(Instant::now()),
                    unchanged,
                ))
                .0
            }
            None => wait_recover(self.changed.wait_while(generation, unchanged)),
        };
        *observed = *current;
    }
}

struct AttachmentScheduleState {
    next: Option<Instant>,
    consecutive_zero_progress_immediate: u32,
}

#[derive(Clone, Copy, Debug)]
struct CycleScheduleDirective {
    wake: MemoryLearningWake,
    zero_progress_idle: bool,
}

/// Only the worker sets a deadline. A producer clears it even if discovery is in flight.
pub(super) struct AttachmentSchedule {
    state: Mutex<AttachmentScheduleState>,
    wake: Arc<WakeState>,
}

impl AttachmentSchedule {
    pub(super) fn attach(
        runtime: &MemoryRuntime,
        wake: &Arc<WakeState>,
        subject_wide: bool,
    ) -> bm_sdk::Result<Arc<Self>> {
        let schedule = Arc::new(Self {
            state: Mutex::new(AttachmentScheduleState {
                next: None,
                consecutive_zero_progress_immediate: 0,
            }),
            wake: Arc::clone(wake),
        });
        if subject_wide {
            runtime.register_subject_learning_wake_sink(schedule.clone())?;
        } else {
            runtime.register_learning_wake_sink(schedule.clone());
        }
        Ok(schedule)
    }

    pub(super) fn invalidate(&self) {
        let mut state = lock_recover(&self.state);
        state.next = None;
        state.consecutive_zero_progress_immediate = 0;
    }

    fn run_if_due(
        &self,
        fallback: Duration,
        run: impl FnOnce() -> CycleScheduleDirective,
    ) -> Instant {
        let started = Instant::now();
        {
            let mut state = lock_recover(&self.state);
            if let Some(deadline) = state.next {
                if deadline > started {
                    return deadline;
                }
            }
            state.next = Some(started);
        }
        let directive = run();
        let now = Instant::now();
        let mut state = lock_recover(&self.state);
        // A notification received during the cycle still owns the next wake.
        if state.next.is_none() {
            state.consecutive_zero_progress_immediate = 0;
            return now;
        }
        let delay = match directive.wake {
            MemoryLearningWake::Immediately if directive.zero_progress_idle => {
                let count = state.consecutive_zero_progress_immediate;
                state.consecutive_zero_progress_immediate = count.saturating_add(1);
                if count == 0 {
                    Duration::ZERO
                } else {
                    let shift = (count - 1).min(16);
                    Duration::from_secs(1u64 << shift).min(fallback)
                }
            }
            MemoryLearningWake::Immediately => {
                state.consecutive_zero_progress_immediate = 0;
                Duration::ZERO
            }
            MemoryLearningWake::After(duration) => {
                state.consecutive_zero_progress_immediate = 0;
                duration.min(fallback)
            }
            MemoryLearningWake::OnNotification => {
                state.consecutive_zero_progress_immediate = 0;
                fallback
            }
        };
        let deadline = now + delay;
        state.next = Some(deadline);
        deadline
    }
}

impl MemoryLearningWakeSink for AttachmentSchedule {
    fn wake(&self) {
        self.invalidate();
        self.wake.notify();
    }
}

struct WorkerDoneGuard<'a> {
    inner: &'a ServiceInner,
    normal_exit: bool,
}

impl Drop for WorkerDoneGuard<'_> {
    fn drop(&mut self) {
        let mut report = lock_recover(&self.inner.report);
        report.state = "stopped".to_string();
        report.reason = if self.normal_exit {
            "shutdown_complete"
        } else {
            "worker_panicked"
        }
        .to_string();
        drop(report);
        let _done = lock_recover(&self.inner.done_lock);
        self.inner.done.store(true, Ordering::Release);
        self.inner.done_signal.notify_all();
    }
}

pub(super) fn service_loop(inner: Arc<ServiceInner>) {
    service_loop_with(inner, run_attachment_cycle);
}

fn service_loop_with(
    inner: Arc<ServiceInner>,
    mut cycle_fn: impl FnMut(&Arc<ServiceInner>, &AttachedRuntime) -> CycleScheduleDirective,
) {
    let _ = inner.worker_thread_id.set(std::thread::current().id());
    let fallback = Duration::from_millis(inner.limits.reconciliation_interval_ms);
    let mut guard = WorkerDoneGuard {
        inner: &inner,
        normal_exit: false,
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut generation = 0;
        while !inner.stop.load(Ordering::Acquire) {
            let attachments = lock_recover(&inner.attachments).clone();
            let mut next = None;
            for attachment in attachments {
                if inner.stop.load(Ordering::Acquire) {
                    break;
                }
                let deadline = attachment
                    .schedule
                    .run_if_due(fallback, || cycle_fn(&inner, &attachment));
                next = Some(next.map_or(deadline, |earlier: Instant| earlier.min(deadline)));
            }
            if !inner.stop.load(Ordering::Acquire) {
                inner.wake.wait_until(&mut generation, next);
            }
        }
    }));
    match outcome {
        Ok(()) => {
            guard.normal_exit = true;
        }
        Err(payload) => {
            drop(guard);
            std::panic::resume_unwind(payload);
        }
    }
}

fn run_attachment_cycle(
    inner: &Arc<ServiceInner>,
    attachment: &AttachedRuntime,
) -> CycleScheduleDirective {
    if !attachment.active.load(Ordering::Acquire) {
        return CycleScheduleDirective {
            wake: MemoryLearningWake::OnNotification,
            zero_progress_idle: false,
        };
    }
    let sequence = inner.worker_sequence.fetch_add(1, Ordering::AcqRel);
    let mut port = OfficialLearningExecutionPort {
        binding_source: Arc::clone(&inner.binding_source),
        credential_resolver: Arc::clone(&inner.credential_resolver),
        http_client_factory: inner.http_client_factory.clone(),
        stop: Arc::clone(&inner.stop),
        attachment_active: Arc::clone(&attachment.active),
        active_lease: Arc::clone(&inner.active_lease),
    };
    let review = inner.review_for(attachment);
    if let Some(gate) = review {
        gate.begin_discovery();
    }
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
    let mut outcome = outcome.map(|cycle| cycle.outcome);
    let mut idle_reason = None;
    let idle = matches!(
        outcome.as_deref(),
        Ok(MemoryLearningCycleOutcome::Idle { reason }) if reason == "no_due_learning_job"
    );
    if !idle {
        if let Some(gate) = review {
            gate.cancel_scan();
        }
    } else if inner.limits.idle_autonomy_tick_enabled {
        match idle_review::coordinate(inner, attachment) {
            Ok(Some((wake, reason))) => {
                idle_reason = Some(reason);
                let idle_wake = wake.unwrap_or(MemoryLearningWake::OnNotification);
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
            Ok(None) => {}
            Err(error) => outcome = Err(error),
        }
    }
    let zero_progress_idle = matches!(
        outcome.as_deref(),
        Ok(MemoryLearningCycleOutcome::Idle { reason })
            if reason != "subject_governance_scan_pending"
                && reason != "governance_source_authority_revoked"
    ) && idle_reason.as_deref() != Some("idle_tick_executed");
    let mut service_report = lock_recover(&inner.report);
    service_report.cycles = service_report.cycles.saturating_add(1);
    let mut attachment_report = lock_recover(&attachment.report);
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
            attachment_report.reason = idle_reason.unwrap_or(reason);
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
    CycleScheduleDirective {
        wake: next_wake,
        zero_progress_idle,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_during_discovery_preempts_the_returned_deadline() {
        let schedule = AttachmentSchedule {
            state: Mutex::new(AttachmentScheduleState {
                next: None,
                consecutive_zero_progress_immediate: 0,
            }),
            wake: Arc::new(WakeState::new()),
        };
        let fallback = Duration::from_secs(60);
        let next = schedule.run_if_due(fallback, || {
            schedule.wake();
            CycleScheduleDirective {
                wake: MemoryLearningWake::After(Duration::from_secs(15)),
                zero_progress_idle: false,
            }
        });
        assert!(next <= Instant::now());
        let next = schedule.run_if_due(fallback, || CycleScheduleDirective {
            wake: MemoryLearningWake::OnNotification,
            zero_progress_idle: false,
        });
        assert!(next > Instant::now());
        assert_eq!(
            schedule.run_if_due(fallback, || panic!("idle queue was scanned")),
            next
        );
    }

    #[test]
    fn zero_progress_idle_immediate_backs_off_without_throttling_subject_scan_or_progress() {
        let schedule = AttachmentSchedule {
            state: Mutex::new(AttachmentScheduleState {
                next: None,
                consecutive_zero_progress_immediate: 0,
            }),
            wake: Arc::new(WakeState::new()),
        };
        let fallback = Duration::from_secs(10);

        // 1st zero-progress immediate retries right away (preserves more_due draining on transient claim loss).
        let before0 = Instant::now();
        let d0 = schedule.run_if_due(fallback, || CycleScheduleDirective {
            wake: MemoryLearningWake::Immediately,
            zero_progress_idle: true,
        });
        assert!(d0.saturating_duration_since(before0) < Duration::from_millis(50));

        // 2nd consecutive zero-progress immediate engages 1s exponential backoff.
        lock_recover(&schedule.state).next = Some(Instant::now() - Duration::from_millis(1));
        let before = Instant::now();
        let d1 = schedule.run_if_due(fallback, || CycleScheduleDirective {
            wake: MemoryLearningWake::Immediately,
            zero_progress_idle: true,
        });
        assert!(d1.saturating_duration_since(before) >= Duration::from_millis(900));

        // 3rd consecutive zero-progress immediate doubles backoff to 2s.
        lock_recover(&schedule.state).next = Some(Instant::now() - Duration::from_millis(1));
        let before2 = Instant::now();
        let d2 = schedule.run_if_due(fallback, || CycleScheduleDirective {
            wake: MemoryLearningWake::Immediately,
            zero_progress_idle: true,
        });
        assert!(d2.saturating_duration_since(before2) >= Duration::from_millis(1_900));

        // Explicit wake/invalidate clears backoff immediately.
        schedule.invalidate();
        assert_eq!(
            lock_recover(&schedule.state).consecutive_zero_progress_immediate,
            0
        );

        // Multi-scope pagination (zero_progress_idle: false) must remain immediate.
        let before3 = Instant::now();
        let d3 = schedule.run_if_due(fallback, || CycleScheduleDirective {
            wake: MemoryLearningWake::Immediately,
            zero_progress_idle: false,
        });
        assert!(d3.saturating_duration_since(before3) < Duration::from_millis(50));
    }

    #[test]
    fn worker_panic_marks_done_immediately_so_shutdown_does_not_wait_until_deadline() {
        use super::super::{
            EnvironmentGovernanceCredentialResolver, GovernanceBindingSource,
            GovernanceProviderBinding, MemoryLearningService, MemoryLearningServiceReport,
            MemoryLearningWorkerLimits, ServiceInner,
        };
        use bm_sdk::{
            MemoryCapabilityPolicy, MemoryIdentity, MemoryPrivacyPolicy, MemoryScope,
            MemoryStoreHandle, ProfileId, StoreBackendConfig,
        };

        struct EmptyBindingSource;
        impl GovernanceBindingSource for EmptyBindingSource {
            fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
                Ok(None)
            }

            fn with_current_binding(
                &self,
                operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
            ) -> bm_sdk::Result<()> {
                operation(None)
            }
        }

        #[cfg(target_os = "macos")]
        let profile = ProfileId::DesktopMacosStandaloneMemory;
        #[cfg(target_os = "linux")]
        let profile = ProfileId::LinuxDeviceStandaloneMemory;
        #[cfg(target_os = "windows")]
        let profile = ProfileId::DesktopWindowsEmbeddedSdk;

        let store = MemoryStoreHandle::open(
            StoreBackendConfig::in_memory(profile).expect("in-memory store"),
        )
        .expect("store handle");
        let mut capability = MemoryCapabilityPolicy::strict_profile();
        capability.maintenance_enabled = true;
        let runtime = Arc::new(
            MemoryRuntime::builder()
                .identity(MemoryIdentity::new("panic-agent", "panic-owner").expect("identity"))
                .scope(MemoryScope::new("console", "panic-chat").expect("scope"))
                .store(store.clone())
                .capability_policy(capability.clone())
                .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
                .build()
                .expect("runtime"),
        );
        let governor = runtime
            .subject_registry()
            .system_governor()
            .expect("system governor");
        let mut scoped_runtime = runtime.scoped_runtime().clone();
        scoped_runtime.actor_subject_id = governor.subject_id.clone();
        let governor_runtime = MemoryRuntime::builder()
            .identity(runtime.identity().clone())
            .scope(runtime.scope().clone())
            .store(store)
            .subject_registry(runtime.subject_registry().clone())
            .subject_relationship_graph(runtime.subject_relationship_graph().clone())
            .subject_id(runtime.subject_id().to_string())
            .scoped_runtime(scoped_runtime)
            .capability_policy(capability)
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .build()
            .expect("governor runtime");
        let control_authorities = governor_runtime
            .learning_service_control_authorities()
            .expect("control authorities");
        let engine = MemoryLearningEngine::attach(Arc::clone(&runtime)).expect("attach");
        let identity = engine.attachment_identity().expect("identity");
        let wake = Arc::new(WakeState::new());
        let registration = Arc::new(AttachedRuntime {
            engine,
            report: Mutex::new(super::super::AttachmentProgress {
                mounted_subject_id: identity.mounted_subject_id().to_string(),
                state: "idle".to_string(),
                last_job_id: None,
                reason: "test_start".to_string(),
                reconciliation: false,
            }),
            identity,
            control_authorities: Arc::new(control_authorities),
            subject_wide: false,
            host_handles: AtomicU64::new(1),
            active: Arc::new(AtomicBool::new(true)),
            schedule: AttachmentSchedule::attach(&runtime, &wake, false).unwrap(),
        });
        let inner = Arc::new(ServiceInner {
            review: None,
            authority: registration.identity.clone(),
            attachments: Mutex::new(vec![registration]),
            config_update_lock: Mutex::new(()),
            binding_source: Arc::new(EmptyBindingSource),
            credential_resolver: Arc::new(EnvironmentGovernanceCredentialResolver),
            http_client_factory: None,
            limits: MemoryLearningWorkerLimits::default(),
            subject_wide: false,
            stop: Arc::new(AtomicBool::new(false)),
            done: AtomicBool::new(false),
            wake,
            done_signal: Condvar::new(),
            done_lock: Mutex::new(()),
            handle: Mutex::new(None),
            active_lease: Arc::new(Mutex::new(None)),
            worker_thread_id: OnceLock::new(),
            worker_sequence: AtomicU64::new(1),
            service_handles: AtomicU64::new(1),
            report: Mutex::new(MemoryLearningServiceReport {
                state: "running".to_string(),
                attachment_count: 1,
                cycles: 0,
                completed_jobs: 0,
                retrying_jobs: 0,
                blocked_jobs: 0,
                cancelled_jobs: 0,
                failed_jobs: 0,
                reason: "test_start".to_string(),
                binding_ready: false,
            }),
        });
        let thread_inner = Arc::clone(&inner);
        let cycle_started = Arc::new(std::sync::Barrier::new(2));
        let worker_started = Arc::clone(&cycle_started);
        let handle = std::thread::Builder::new()
            .name("panic-test-worker".to_string())
            .spawn(move || {
                service_loop_with(thread_inner, move |_, _| {
                    worker_started.wait();
                    panic!("injected worker boom");
                });
            })
            .expect("spawn test worker");
        *lock_recover(&inner.handle) = Some(handle);
        let service = MemoryLearningService {
            inner: Arc::clone(&inner),
        };

        cycle_started.wait();
        let started = Instant::now();
        let err = service
            .shutdown(started + Duration::from_secs(5))
            .expect_err("panicked worker must surface error on shutdown");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "shutdown waited too long after worker panic: {:?}",
            started.elapsed()
        );
        assert!(
            err.to_string().contains("learning worker panicked"),
            "{err}"
        );
        assert_eq!(lock_recover(&inner.report).reason, "worker_panicked");
    }
}

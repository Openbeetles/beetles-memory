use super::*;
use std::time::Duration;

/// When a synchronous caller should run the next learning cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryLearningWake {
    Immediately,
    After(Duration),
    OnNotification,
}

#[derive(Debug)]
pub struct MemoryLearningCycleReport {
    pub outcome: Box<MemoryLearningCycleOutcome>,
    pub next_wake: MemoryLearningWake,
}

pub(crate) struct LearningQueueDiscovery<T> {
    pub(crate) due: Option<T>,
    pub(crate) next_due_at: Option<u64>,
    pub(crate) has_more_due: bool,
}

impl<T> Default for LearningQueueDiscovery<T> {
    fn default() -> Self {
        Self {
            due: None,
            next_due_at: None,
            has_more_due: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct SemanticLearningDiscovery {
    pub(crate) due: Option<Box<PostTurnGovernanceJob>>,
    pub(crate) blocked: Option<(Box<PostTurnGovernanceJob>, &'static str)>,
    pub(crate) next_due_at: Option<u64>,
    pub(crate) has_more_due: bool,
    pub(crate) scan_pending: bool,
}

fn earliest(first: Option<u64>, second: Option<u64>) -> Option<u64> {
    first.into_iter().chain(second).min()
}

impl MemoryLearningWake {
    fn at(deadline: Option<u64>, now_secs: u64) -> Self {
        match deadline {
            Some(at) if at <= now_secs => Self::Immediately,
            Some(at) => Self::After(Duration::from_secs(at - now_secs)),
            None => Self::OnNotification,
        }
    }
}

impl MemoryLearningEngine {
    #[cfg(not(feature = "target-esp"))]
    pub(super) fn probe_semantic_lane(runtime: &MemoryRuntime) -> Result<()> {
        runtime.discover_semantic_governance_job(runtime.governance_now_secs(), false)?;
        Ok(())
    }

    #[cfg(feature = "target-esp")]
    pub(super) fn probe_semantic_lane(runtime: &MemoryRuntime) -> Result<()> {
        runtime.discover_semantic_governance_job(false, runtime.governance_now_secs(), false)?;
        Ok(())
    }

    #[cfg(not(feature = "target-esp"))]
    pub(super) fn discover_learning_lanes(
        &self,
        now_secs: u64,
        execution_available: bool,
    ) -> Result<(
        SemanticLearningDiscovery,
        LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
    )> {
        if let Some(scan) = &self.subject_scan {
            return self.runtime.discover_subject_learning_lanes(
                scan,
                now_secs,
                execution_available,
            );
        }
        Ok((
            self.runtime
                .discover_semantic_governance_job(now_secs, execution_available)?,
            self.discover_procedural_lane(now_secs)?,
        ))
    }

    #[cfg(feature = "target-esp")]
    pub(super) fn discover_learning_lanes(
        &self,
        now_secs: u64,
        execution_available: bool,
    ) -> Result<(
        SemanticLearningDiscovery,
        LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
    )> {
        Ok((
            self.runtime.discover_semantic_governance_job(
                self.subject_wide,
                now_secs,
                execution_available,
            )?,
            self.discover_procedural_lane(now_secs)?,
        ))
    }

    #[inline(never)]
    pub fn run_due_cycle(
        &self,
        request: MemoryLearningCycleRequest,
        port: &mut dyn GovernanceExecutionPort,
    ) -> Result<MemoryLearningCycleReport> {
        let (outcome, next_wake) = self.dispatch_due_job(&request, port)?;
        Ok(MemoryLearningCycleReport { outcome, next_wake })
    }

    #[inline(never)]
    fn dispatch_due_job(
        &self,
        request: &MemoryLearningCycleRequest,
        port: &mut dyn GovernanceExecutionPort,
    ) -> Result<(Box<MemoryLearningCycleOutcome>, MemoryLearningWake)> {
        request.validate()?;
        self.runtime.ensure_subject_authority()?;
        let now = self.runtime.governance_now_secs();
        let (semantic, procedural) =
            self.discover_learning_lanes(now, port.execution_available())?;
        let next_at = earliest(semantic.next_due_at, procedural.next_due_at);
        let more_due = semantic.scan_pending
            || semantic.has_more_due
            || procedural.has_more_due
            || (semantic.due.is_some() && procedural.due.is_some());
        let outcome = match (semantic.due, procedural.due) {
            (None, None) => {
                let outcome = match semantic.blocked {
                    Some((job, reason)) => boxed_blocked_outcome(job, reason),
                    None if semantic.scan_pending => {
                        boxed_idle_outcome("subject_governance_scan_pending")
                    }
                    None => boxed_idle_outcome("no_due_learning_job"),
                };
                let wake = if semantic.scan_pending {
                    MemoryLearningWake::Immediately
                } else {
                    MemoryLearningWake::at(next_at, self.runtime.governance_now_secs())
                };
                return Ok((outcome, wake));
            }
            // Alternate only when both queues actually compete for this cycle.
            (Some(job), Some(_)) if self.next_lane.fetch_xor(1, Ordering::Relaxed) != 0 => {
                self.run_semantic_job(job, request, now, port)?
            }
            (_, Some(job)) => self.run_procedural_cycle(job, request, now)?,
            (Some(job), None) => self.run_semantic_job(job, request, now, port)?,
        };
        let finished_at = self.runtime.governance_now_secs();
        let wake = if more_due {
            MemoryLearningWake::Immediately
        } else {
            // Completion and reconciliation can enqueue dependent work in their commit.
            // A lost claim needs a fresh discovery of the winning lease.
            match outcome.as_ref() {
                MemoryLearningCycleOutcome::Retrying(state) => MemoryLearningWake::at(
                    earliest(next_at, state.job.next_attempt_at),
                    finished_at,
                ),
                MemoryLearningCycleOutcome::Yielded(state) => MemoryLearningWake::at(
                    earliest(next_at, state.job.next_attempt_at),
                    finished_at,
                ),
                MemoryLearningCycleOutcome::ProceduralRetrying(state) => MemoryLearningWake::at(
                    earliest(next_at, state.job.next_attempt_at),
                    finished_at,
                ),
                MemoryLearningCycleOutcome::Blocked(_)
                | MemoryLearningCycleOutcome::ProceduralBlocked(_) => {
                    MemoryLearningWake::at(next_at, finished_at)
                }
                MemoryLearningCycleOutcome::Idle { .. } => MemoryLearningWake::at(
                    earliest(next_at, Some(finished_at.saturating_add(1))),
                    finished_at,
                ),
                _ => MemoryLearningWake::Immediately,
            }
        };
        Ok((outcome, wake))
    }

    #[inline(never)]
    fn run_semantic_job(
        &self,
        job: Box<PostTurnGovernanceJob>,
        request: &MemoryLearningCycleRequest,
        now_secs: u64,
        port: &mut dyn GovernanceExecutionPort,
    ) -> Result<Box<MemoryLearningCycleOutcome>> {
        // Discovery limits the scanned scopes. Even a single chat can serve
        // multiple actors, so verify the source before any lease or policy write.
        let scoped = self.with_runtime(
            self.runtime
                .runtime_for_subject_governance_job_or_unverified_scope(&job)?,
        );
        match scoped.claim_due_semantic_governance_job(job, request, now_secs)? {
            ClaimSemanticOutcome::Claimed(claimed, binding) => scoped
                .execute_claimed_semantic_governance_job_boxed(claimed, binding, request, port),
            ClaimSemanticOutcome::Blocked(job, reason) => Ok(boxed_blocked_outcome(job, reason)),
            ClaimSemanticOutcome::Idle(reason) => Ok(boxed_idle_outcome(reason)),
        }
    }
}

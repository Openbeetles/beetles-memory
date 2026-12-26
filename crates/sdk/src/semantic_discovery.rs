#[cfg(all(
    not(feature = "target-esp"),
    any(
        all(test, feature = "sqlite-store"),
        feature = "nonproduction-replay-harness"
    )
))]
use std::cmp::Ordering;
#[cfg(not(feature = "target-esp"))]
use std::sync::{atomic, Mutex};

use bm_core::memory::{
    PostTurnGovernanceExecutionBlockReasonV1, PostTurnGovernanceJob, PostTurnGovernanceJobRefV2,
    PostTurnGovernanceJobStatusV2,
};
use bm_core::{Error, Result};

use crate::learning::SemanticLearningDiscovery;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Eligibility {
    Ready,
    Configuration,
    Policy,
    Capability,
    Future,
    Terminal,
}

/// Priority in the active-job report. Only the first class is runnable without
/// an external state change. A future lease becomes eligible at its expiry.
fn priority(
    status: PostTurnGovernanceJobStatusV2,
    next_attempt_at: Option<u64>,
    lease_until: Option<u64>,
    now: u64,
) -> (Eligibility, Option<u64>) {
    use PostTurnGovernanceJobStatusV2::*;
    let deadline = match status {
        Pending | RetryWaiting => next_attempt_at,
        Leased => lease_until,
        BlockedConfiguration => return (Eligibility::Configuration, None),
        BlockedPolicy => return (Eligibility::Policy, None),
        BlockedCapability => return (Eligibility::Capability, None),
        Succeeded | Cancelled | DeadLetter => return (Eligibility::Terminal, None),
    };
    match deadline.filter(|at| *at > now) {
        Some(at) => (Eligibility::Future, Some(at)),
        None => (Eligibility::Ready, None),
    }
}

#[cfg(all(
    not(feature = "target-esp"),
    any(
        all(test, feature = "sqlite-store"),
        feature = "nonproduction-replay-harness"
    )
))]
pub(crate) fn active_job_order(
    left: &PostTurnGovernanceJob,
    right: &PostTurnGovernanceJob,
    now: u64,
) -> Ordering {
    let rank = |job: &PostTurnGovernanceJob| {
        (
            priority(job.status, job.next_attempt_at, job.lease_until, now).0,
            job.next_attempt_at.unwrap_or(job.created_at),
            job.created_at,
        )
    };
    rank(left)
        .cmp(&rank(right))
        .then_with(|| left.job_id.cmp(&right.job_id))
}

pub(crate) fn configuration_block(
    reason: Option<PostTurnGovernanceExecutionBlockReasonV1>,
    has_binding: impl FnOnce() -> Result<bool>,
) -> Result<Option<&'static str>> {
    if reason.is_some_and(|reason| {
        reason != PostTurnGovernanceExecutionBlockReasonV1::BindingUnavailable
    }) {
        return Ok(Some("governance_configuration_requires_authorized_resume"));
    }
    Ok((!has_binding()?).then_some("governance_execution_binding_unavailable"))
}

struct Candidate {
    rank: Eligibility,
    scope_key: String,
    reference: PostTurnGovernanceJobRefV2,
    loaded: Option<Box<PostTurnGovernanceJob>>,
}

impl Candidate {
    fn order(&self) -> (Eligibility, u64, u64, &str) {
        let job = &self.reference;
        (
            self.rank,
            job.next_attempt_at.unwrap_or(job.created_at),
            job.created_at,
            &job.job_id,
        )
    }

    fn check(&self, job: &PostTurnGovernanceJob) -> Result<()> {
        if job.scope_index_key != self.scope_key
            || PostTurnGovernanceJobRefV2::from_job(job) != self.reference
        {
            return Err(Error::conflict(
                "post_turn_governance_job_discovery",
                "scheduling reference differs from governance job authority",
            ));
        }
        Ok(())
    }

    fn load(
        mut self,
        read: &mut impl FnMut(&str) -> Result<Box<PostTurnGovernanceJob>>,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        if let Some(job) = self.loaded.take() {
            return Ok(job);
        }
        let job = read(&self.reference.job_id)?;
        self.check(&job)?;
        Ok(job)
    }
}

pub(crate) struct ConfigurationProbe {
    pub(crate) reason: Option<&'static str>,
    pub(crate) loaded: Option<Box<PostTurnGovernanceJob>>,
}

#[derive(Default)]
pub(crate) struct SemanticJobSchedule {
    ready: Option<Candidate>,
    blocked: Option<(Candidate, &'static str)>,
    has_more_due: bool,
    next_due_at: Option<u64>,
}

#[cfg(not(feature = "target-esp"))]
#[derive(Default)]
pub(crate) struct SubjectGovernanceScanState {
    generation: atomic::AtomicU64,
    pub(crate) continuation: Mutex<Option<SubjectGovernanceScan>>,
}

#[cfg(not(feature = "target-esp"))]
impl SubjectGovernanceScanState {
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(atomic::Ordering::Acquire)
    }
}

#[cfg(not(feature = "target-esp"))]
impl crate::MemoryLearningWakeSink for SubjectGovernanceScanState {
    fn wake(&self) {
        self.generation.fetch_add(1, atomic::Ordering::AcqRel);
    }
}

#[cfg(not(feature = "target-esp"))]
pub(crate) struct SubjectGovernanceScan {
    pub(crate) after: String,
    pub(crate) semantic_done: bool,
    pub(crate) procedural_after: String,
    pub(crate) started_at: u64,
    pub(crate) execution_available: bool,
    pub(crate) wake_generation: u64,
    pub(crate) schedule: SemanticJobSchedule,
    pub(crate) procedural:
        crate::learning::LearningQueueDiscovery<Box<bm_core::memory::ProceduralFeedbackJobV2>>,
}

impl SemanticJobSchedule {
    #[cfg(not(feature = "target-esp"))]
    pub(crate) fn release_cached_jobs(&mut self) {
        if let Some(candidate) = self.ready.as_mut() {
            candidate.loaded = None;
        }
        if let Some((candidate, _)) = self.blocked.as_mut() {
            candidate.loaded = None;
        }
    }

    pub(crate) fn observe(
        &mut self,
        scope_key: &str,
        reference: PostTurnGovernanceJobRefV2,
        now: u64,
        execution_available: bool,
        inspect_configuration: impl FnOnce(&PostTurnGovernanceJobRefV2) -> Result<ConfigurationProbe>,
    ) -> Result<()> {
        let (rank, deadline) = priority(
            reference.status,
            reference.next_attempt_at,
            reference.lease_until,
            now,
        );
        if let Some(at) = deadline {
            self.next_due_at = Some(self.next_due_at.map_or(at, |known| at.min(known)));
            return Ok(());
        }
        if rank == Eligibility::Terminal {
            return Ok(());
        }
        // Once ordinary work wins, defer reading possible binding recoveries
        // until the next discovery. Keeping this hint cannot mask runnable work.
        if rank == Eligibility::Configuration
            && self
                .ready
                .as_ref()
                .is_some_and(|ready| ready.rank == Eligibility::Ready)
        {
            self.has_more_due = true;
            return Ok(());
        }
        let mut candidate = Candidate {
            rank,
            scope_key: scope_key.to_owned(),
            reference,
            loaded: None,
        };
        let reason = match rank {
            Eligibility::Configuration => {
                let probe = inspect_configuration(&candidate.reference)?;
                if let Some(job) = probe.loaded {
                    candidate.check(&job)?;
                    candidate.loaded = Some(job);
                }
                probe.reason
            }
            Eligibility::Policy => Some("governance_policy_requires_explicit_resume"),
            Eligibility::Capability if !execution_available => {
                Some("governance_execution_capability_unavailable")
            }
            _ => None,
        };
        if let Some(reason) = reason {
            if self.ready.is_none()
                && self
                    .blocked
                    .as_ref()
                    .is_none_or(|(old, _)| candidate.order() < old.order())
            {
                self.blocked = Some((candidate, reason));
            }
        } else {
            self.has_more_due |= self.ready.is_some();
            if self
                .ready
                .as_ref()
                .is_none_or(|old| candidate.order() < old.order())
            {
                self.ready = Some(candidate);
                self.blocked = None;
            }
        }
        Ok(())
    }

    pub(crate) fn resolve(
        self,
        mut read: impl FnMut(&str) -> Result<Box<PostTurnGovernanceJob>>,
    ) -> Result<SemanticLearningDiscovery> {
        Ok(SemanticLearningDiscovery {
            due: self.ready.map(|ready| ready.load(&mut read)).transpose()?,
            blocked: self
                .blocked
                .map(|(job, reason)| job.load(&mut read).map(|job| (job, reason)))
                .transpose()?,
            has_more_due: self.has_more_due,
            next_due_at: self.next_due_at,
            scan_pending: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bm_core::memory::{
        PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceIdentityV2,
        PostTurnGovernancePrivacyAuthorityV1,
    };

    #[cfg(not(feature = "target-esp"))]
    #[test]
    fn subject_scan_ignores_notifications_from_other_subjects() {
        let registry = crate::learning_wake::LearningWakeRegistry::default();
        let scan = std::sync::Arc::new(SubjectGovernanceScanState::default());
        let identity = |subject: &str, channel: &str| {
            crate::MemoryLearningAttachmentIdentity::new(
                "store".to_owned(),
                "registry".to_owned(),
                "space".to_owned(),
                subject.to_owned(),
                channel.to_owned(),
                "chat".to_owned(),
            )
        };
        registry.register(
            identity("agent-a", "cli"),
            crate::learning_wake::LearningWakeScopeMode::SubjectWide,
            scan.clone(),
        );
        registry.notify(|| Ok(identity("agent-b", "web")));
        assert_eq!(scan.generation(), 0);
        registry.notify(|| Ok(identity("agent-a", "web")));
        assert_eq!(scan.generation(), 1);

        let exact = std::sync::Arc::new(SubjectGovernanceScanState::default());
        registry.register(
            identity("agent-a", "cli"),
            crate::learning_wake::LearningWakeScopeMode::ExactScope,
            exact.clone(),
        );
        // Duplicate exact registration must deduplicate and not double-wake.
        registry.register(
            identity("agent-a", "cli"),
            crate::learning_wake::LearningWakeScopeMode::ExactScope,
            exact.clone(),
        );
        registry.notify(|| Ok(identity("agent-a", "web")));
        assert_eq!(exact.generation(), 0);
        registry.notify(|| Ok(identity("agent-a", "cli")));
        assert_eq!(exact.generation(), 1);
    }

    fn job(turn_id: &str, now: u64) -> PostTurnGovernanceJob {
        let digest = format!("sha256:{}", "a".repeat(64));
        PostTurnGovernanceJob::pending(
            PostTurnGovernanceIdentityV2::new(
                "space:test",
                "agent:test",
                "sdk",
                "chat",
                "conversation",
                turn_id,
            )
            .unwrap(),
            1,
            &digest,
            &digest,
            PostTurnGovernanceExecutionBindingV1::Unbound,
            PostTurnGovernancePrivacyAuthorityV1 {
                policy_schema_version: 1,
                exact_policy_digest: digest.clone(),
            },
            vec![],
            0,
            5,
            now,
        )
        .unwrap()
    }

    fn observe(
        plan: &mut SemanticJobSchedule,
        job: &PostTurnGovernanceJob,
        now: u64,
        binding: bool,
    ) {
        plan.observe(
            &job.scope_index_key,
            PostTurnGovernanceJobRefV2::from_job(job),
            now,
            true,
            |_| {
                Ok(ConfigurationProbe {
                    loaded: None,
                    reason: configuration_block(None, || Ok(binding))?,
                })
            },
        )
        .unwrap();
    }

    #[test]
    fn future_retries_and_leases_return_the_earliest_deadline_across_the_whole_index_without_body_reads(
    ) {
        let mut plan = SemanticJobSchedule::default();
        for attempt in 0..40 {
            let mut retry = job(&format!("retry-{attempt}"), 42);
            retry.status = PostTurnGovernanceJobStatusV2::RetryWaiting;
            retry.next_attempt_at = Some(300 + attempt);
            observe(&mut plan, &retry, 50, false);
        }
        let mut lease = job("last-lease", 44);
        lease.status = PostTurnGovernanceJobStatusV2::Leased;
        lease.lease_until = Some(51);
        observe(&mut plan, &lease, 50, false);
        let result = plan.resolve(|_| panic!("future body read")).unwrap();
        assert_eq!(result.next_due_at, Some(51));
        assert!(result.due.is_none() && result.blocked.is_none() && !result.has_more_due);

        let mut plan = SemanticJobSchedule::default();
        observe(&mut plan, &lease, 51, false);
        let result = plan
            .resolve(|id| {
                assert_eq!(id, lease.job_id);
                Ok(Box::new(lease.clone()))
            })
            .unwrap();
        assert_eq!(result.due.unwrap().job_id, lease.job_id);
        assert!(result.next_due_at.is_none());
    }

    #[test]
    fn recoverable_binding_behind_unchanged_blocks_remains_discoverable() {
        let mut plan = SemanticJobSchedule::default();
        for i in 0..160 {
            observe(&mut plan, &job(&format!("parked-{i}"), 42), 51, false);
        }
        let second = job("binding-installed", 43);
        observe(&mut plan, &second, 51, true);
        let result = plan
            .resolve(|id| {
                assert_eq!(id, second.job_id);
                Ok(Box::new(second.clone()))
            })
            .unwrap();
        assert_eq!(result.due.unwrap().job_id, second.job_id);
        assert!(!result.has_more_due);
    }

    #[test]
    fn ordinary_work_precedes_external_blocks_and_retains_backlog_hint() {
        let mut first = job("first", 41);
        first.status = PostTurnGovernanceJobStatusV2::Pending;
        first.next_attempt_at = Some(42);
        let mut second = job("second", 42);
        second.status = PostTurnGovernanceJobStatusV2::Pending;
        second.next_attempt_at = Some(43);
        let mut plan = SemanticJobSchedule::default();
        for job in [&job("parked", 40), &second, &first] {
            observe(&mut plan, job, 50, false);
        }
        let result = plan
            .resolve(|id| {
                assert_eq!(id, first.job_id);
                Ok(Box::new(first.clone()))
            })
            .unwrap();
        assert_eq!(result.due.unwrap().job_id, first.job_id);
        assert!(result.has_more_due);
    }

    #[test]
    fn capability_recovery_requires_a_port_that_can_execute() {
        let mut job = job("needs-capability", 42);
        job.status = PostTurnGovernanceJobStatusV2::BlockedCapability;
        for available in [false, true] {
            let mut schedule = SemanticJobSchedule::default();
            schedule
                .observe(
                    &job.scope_index_key,
                    PostTurnGovernanceJobRefV2::from_job(&job),
                    50,
                    available,
                    |_| panic!("capability gate read the binding"),
                )
                .unwrap();
            let result = schedule.resolve(|_| Ok(Box::new(job.clone()))).unwrap();
            assert_eq!(result.due.is_some(), available);
            assert_eq!(
                result.blocked.map(|(_, reason)| reason),
                (!available).then_some("governance_execution_capability_unavailable")
            );
            assert!(result.next_due_at.is_none() && !result.has_more_due);
        }
    }
}

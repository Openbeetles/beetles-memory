use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
pub(super) struct WakeCounter(AtomicUsize);

impl crate::MemoryLearningWakeSink for WakeCounter {
    fn wake(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

impl WakeCounter {
    pub(super) fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

#[test]
fn committed_reconciliation_and_explicit_resume_wake_the_learning_service() {
    let store = platform();
    let memory = runtime(&store, &default_agent_subject_id("pfi2-agent"));
    memory
        .commit_transcript(crate::MemoryTranscriptCommitRequest {
            turn: request(&memory, "manual-governance-resume").turn,
            host_refs: Vec::new(),
        })
        .unwrap();
    let wake = Arc::new(WakeCounter::default());
    memory.register_learning_wake_sink(wake.clone());
    let reconcile = || {
        memory.reconcile_governance_intents(crate::MemoryGovernanceReconcileRequest { limit: 1 })
    };
    assert_eq!(reconcile().unwrap().created, 1);
    assert_eq!(wake.count(), 1);
    assert_eq!(reconcile().unwrap().created, 0);
    assert_eq!(wake.count(), 1);

    let blocked = memory
        .active_governance_jobs(crate::MemoryGovernanceActiveJobsRequest { limit: 1 })
        .unwrap()
        .jobs
        .pop()
        .unwrap();
    assert_eq!(
        blocked.status,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration
    );
    let request = crate::MemoryGovernanceJobResumeRequest {
        job_id: blocked.job_id,
    };
    let resumed = memory.resume_governance_job(request.clone()).unwrap();
    assert_eq!(resumed.job.status, PostTurnGovernanceJobStatusV2::Pending);
    assert_eq!(wake.count(), 2);
    assert!(memory.resume_governance_job(request).is_err());
    assert_eq!(wake.count(), 2);
}

#[test]
fn procedural_discovery_finds_the_next_retry_and_expired_lease() {
    let store = platform();
    let governor = runtime(&store, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&store, &default_agent_subject_id("pfi2-agent"));
    let producer = grant(&governor);
    let capability = governor
        .procedural_submission_capability(&producer.binding.revision_ref().unwrap())
        .unwrap();
    let now = memory.governance_now_secs();
    let empty = memory.discover_procedural_feedback_jobs(now).unwrap();
    assert!(empty.due.is_none());
    assert!(empty.next_due_at.is_none());

    let enqueue = |turn| {
        memory
            .finalize_turn_with_procedural_evidence(&capability, request(&memory, turn))
            .unwrap()
            .procedural_learning
            .job_id
            .unwrap()
    };
    let a = enqueue("scheduled-one");
    let b = enqueue("scheduled-two");
    let ready = memory.discover_procedural_feedback_jobs(now).unwrap();
    assert!(ready.has_more_due);
    assert!(ready.next_due_at.is_none());
    assert_eq!(ready.due.unwrap().job_id, *std::cmp::min(&a, &b));

    let lease_until = now + 80;
    memory
        .claim_due_procedural_feedback_job(&a, "first", lease_until)
        .unwrap();
    let claimed = memory
        .claim_due_procedural_feedback_job(&b, "second", now + 90)
        .unwrap();
    let retry_at = memory
        .retry_claimed_procedural_feedback_job(
            &claimed,
            "second",
            ProceduralFeedbackErrorClassV1::StoreUnavailable,
        )
        .unwrap()
        .next_attempt_at
        .unwrap();
    assert!(now < retry_at && retry_at < lease_until);
    let waiting = memory.discover_procedural_feedback_jobs(now).unwrap();
    assert!(waiting.due.is_none());
    assert!(!waiting.has_more_due);
    assert_eq!(waiting.next_due_at, Some(retry_at));
    let retry = memory.discover_procedural_feedback_jobs(retry_at).unwrap();
    assert_eq!(retry.due.unwrap().job_id, b);
    assert_eq!(retry.next_due_at, Some(lease_until));
    assert!(!retry.has_more_due);
    let abandoned_lease = memory
        .discover_procedural_feedback_jobs(lease_until)
        .unwrap();
    assert!(abandoned_lease.has_more_due);
    assert!(abandoned_lease.next_due_at.is_none());
}

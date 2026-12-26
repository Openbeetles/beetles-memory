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
        memory.reconcile_governance_intents_internal(crate::MemoryGovernanceReconcileRequest {
            limit: 1,
        })
    };
    assert_eq!(reconcile().unwrap().created, 1);
    assert_eq!(wake.count(), 1);
    assert_eq!(reconcile().unwrap().created, 0);
    assert_eq!(wake.count(), 1);

    let blocked = memory
        .active_governance_jobs_internal(crate::MemoryGovernanceActiveJobsRequest { limit: 1 })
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

#[test]
fn subject_learning_executes_cross_channel_feedback_in_its_source_scope() {
    use crate::{
        AuthorizedGovernanceEnvelope, GovernanceEgressAuthority, GovernanceExecutionOperation,
        GovernanceExecutionPort, GovernanceExecutionPortFailure,
        ImmutableGovernanceExecutionBinding, MemoryLearningCycleOutcome,
        MemoryLearningCycleRequest, MemoryLearningEngine,
    };

    struct LocalOnly;
    impl GovernanceExecutionPort for LocalOnly {
        fn execution_available(&self) -> bool {
            false
        }

        fn execute(
            &mut self,
            _: &AuthorizedGovernanceEnvelope,
            _: &ImmutableGovernanceExecutionBinding,
            _: &GovernanceEgressAuthority,
            _: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            panic!("procedural feedback must not invoke a model")
        }
    }

    let store = platform();
    let agent = default_agent_subject_id("pfi2-agent");
    let governor_id = system_governor_subject_id("pfi2-owner");
    let worker = Arc::new(runtime(&store, &agent));
    let producer = runtime_in_channel_and_chat(&store, &agent, None, "web", "web-chat");
    let governor = runtime_in_channel_and_chat(&store, &governor_id, None, "web", "web-chat");
    let binding = grant(&governor);
    let capability = governor
        .procedural_submission_capability(&binding.binding.revision_ref().unwrap())
        .unwrap();
    let job_id = producer
        .finalize_turn_with_procedural_evidence(
            &capability,
            request(&producer, "cross-channel-feedback"),
        )
        .unwrap()
        .procedural_learning
        .job_id
        .unwrap();

    let cycle = |engine: &MemoryLearningEngine| {
        *engine
            .run_due_cycle(
                MemoryLearningCycleRequest {
                    lease_owner: "subject-feedback-worker".into(),
                    lease_duration_secs: 60,
                },
                &mut LocalOnly,
            )
            .unwrap()
            .outcome
    };
    let exact = MemoryLearningEngine::attach(Arc::clone(&worker)).unwrap();
    assert!(matches!(
        cycle(&exact),
        MemoryLearningCycleOutcome::Idle { .. }
    ));
    let wide = MemoryLearningEngine::attach_subject_wide(worker).unwrap();
    let outcome = cycle(&wide);
    let MemoryLearningCycleOutcome::ProceduralCompleted(report) = outcome else {
        panic!("subject-wide worker did not complete the source job: {outcome:?}");
    };
    assert_eq!(report.job.job_id, job_id);
    assert_eq!(report.job.status, ProceduralFeedbackJobStatusV1::Succeeded);
    assert_eq!(
        report.job.feedback_source().unwrap().identity.channel_id,
        "web"
    );
    assert_eq!(
        report.job.feedback_source().unwrap().identity.chat_id,
        "web-chat"
    );
    assert!(!report.replayed);
    assert!(matches!(
        cycle(&wide),
        MemoryLearningCycleOutcome::Idle { .. } | MemoryLearningCycleOutcome::Blocked(_)
    ));
}

#[test]
fn subject_procedural_discovery_paginates_producer_scopes_within_cycle_budget() {
    use crate::{
        AuthorizedGovernanceEnvelope, GovernanceEgressAuthority, GovernanceExecutionOperation,
        GovernanceExecutionPort, GovernanceExecutionPortFailure,
        ImmutableGovernanceExecutionBinding, MemoryLearningCycleOutcome,
        MemoryLearningCycleRequest, MemoryLearningEngine, MemoryLearningWake,
    };

    struct LocalOnly;
    impl GovernanceExecutionPort for LocalOnly {
        fn execution_available(&self) -> bool {
            false
        }
        fn execute(
            &mut self,
            _: &AuthorizedGovernanceEnvelope,
            _: &ImmutableGovernanceExecutionBinding,
            _: &GovernanceEgressAuthority,
            _: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            panic!("procedural feedback must not invoke a model")
        }
    }

    let store = platform();
    let agent = default_agent_subject_id("pfi2-agent");
    let governor_id = system_governor_subject_id("pfi2-owner");
    let worker = Arc::new(runtime(&store, &agent));

    let mut keyed_scopes = Vec::new();
    for idx in 0..9 {
        let chat = format!("web-chat-{idx}");
        let producer = runtime_in_channel_and_chat(&store, &agent, None, "web", &chat);
        let governor = runtime_in_channel_and_chat(&store, &governor_id, None, "web", &chat);
        let binding = governor
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: format!("register-pfi2-witness-{idx}"),
                expected_revision: None,
                state: ProceduralProducerStateV1::Active,
                spec: ProceduralProducerSpecV1 {
                    binding_id: format!("witness-{idx}"),
                    scope: governor.procedural_producer_scope(),
                    principal: ProceduralProducerPrincipalV1::LocalCapability {
                        capability_id: "executor-a".into(),
                    },
                    source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
                    claims: ProceduralProducerClaimsV1 {
                        execution_facts: true,
                        method_declarations: true,
                        usage_feedback: false,
                        method_learning_materials: false,
                        method_adoptions: false,
                        method_task_evaluations: false,
                        source_classifications: vec![
                            ProceduralSourceSensitivity::NonPrivate,
                            ProceduralSourceSensitivity::Private,
                            ProceduralSourceSensitivity::Unknown,
                        ],
                    },
                    tools: vec![ProceduralProducerToolV1 {
                        registry_ref: registry().registry_ref(),
                        tool_id: "extract".into(),
                        schema_fingerprint: "schema-a".into(),
                    }],
                    method_evaluators: Vec::new(),
                    source_config_ref: "host-executor-a".into(),
                },
            })
            .unwrap();
        let key = producer
            .procedural_producer_scope()
            .scope_index_key()
            .unwrap();
        keyed_scopes.push((key, chat, producer, governor, binding));
    }
    keyed_scopes.sort_by(|a, b| a.0.cmp(&b.0));
    let (_, last_chat, last_producer, last_governor, last_binding) = keyed_scopes.pop().unwrap();
    let capability = last_governor
        .procedural_submission_capability(&last_binding.binding.revision_ref().unwrap())
        .unwrap();
    let job_id = last_producer
        .finalize_turn_with_procedural_evidence(
            &capability,
            request(&last_producer, "paged-procedural-feedback"),
        )
        .unwrap()
        .procedural_learning
        .job_id
        .unwrap();

    let wide = MemoryLearningEngine::attach_subject_wide(worker).unwrap();
    let req = || MemoryLearningCycleRequest {
        lease_owner: "paged-proc-worker".into(),
        lease_duration_secs: 60,
    };
    let page1 = wide.run_due_cycle(req(), &mut LocalOnly).unwrap();
    assert!(
        matches!(
            *page1.outcome,
            MemoryLearningCycleOutcome::Idle { ref reason }
                if reason == "subject_governance_scan_pending"
        ),
        "expected page 1 scan pending, got {:?}",
        page1.outcome
    );
    assert_eq!(page1.next_wake, MemoryLearningWake::Immediately);

    let page2 = wide.run_due_cycle(req(), &mut LocalOnly).unwrap();
    let MemoryLearningCycleOutcome::ProceduralCompleted(done) = *page2.outcome else {
        panic!(
            "expected ProceduralCompleted on page 2, got {:?}",
            page2.outcome
        );
    };
    assert_eq!(done.job.job_id, job_id);
    assert_eq!(
        done.job.feedback_source().unwrap().identity.chat_id,
        last_chat
    );
}

use super::{
    default_agent_subject_id, finalize_request, runtime_for_subject_and_actor, support,
    two_agent_registry, GovernanceCredentialRequest, GovernanceCredentialResolver, MemoryIdentity,
    MemoryLearningService, MemoryLearningServiceStatusRequest, MemoryRuntime, MemoryScope,
    MemoryStoreHandle, PostTurnGovernanceJobStatusV2, ResolvedGovernanceCredential,
    StoreBackendConfig,
};
use bm_entry::{
    EntryGovernanceModelProtocol, GovernanceBindingSource, GovernanceProviderBinding,
    MemoryLearningAttachment, MemoryLearningAttachmentStatusRequest, MemoryLearningWorkerLimits,
};
use bm_sdk::{
    AuthorizedGovernanceEnvelope, GovernanceEgressAuthority, GovernanceExecutionOperation,
    GovernanceExecutionPort, GovernanceExecutionPortFailure, ImmutableGovernanceExecutionBinding,
    MemoryClock, MemoryGovernanceBindingInstallRequest, MemoryGovernanceJobStatusRequest,
    MemoryLearningCycleRequest, MemoryLearningEngine, PostTurnGovernanceJob,
    PostTurnGovernanceProviderProtocolV1,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[path = "sqlite_scheduling_trace.rs"]
mod trace;

const ROOT_ENV: &str = "BM_TEST_LEARNING_SCHEDULING_ROOT";
const STAGE_ENV: &str = "BM_TEST_LEARNING_SCHEDULING_STAGE";
const CLAIMED_EXIT: i32 = 73;
const NOW: u64 = 1_900_000_000;
const WINDOW: Duration = Duration::from_millis(2_050);

struct Clock(AtomicU64);

#[derive(Default)]
struct WakeCount(AtomicU64);

impl bm_sdk::MemoryLearningWakeSink for WakeCount {
    fn wake(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl MemoryClock for Clock {
    fn now_secs(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct Fixture {
    store: MemoryStoreHandle,
    runtime: Arc<MemoryRuntime>,
    governor: Arc<MemoryRuntime>,
    clock: Arc<Clock>,
}

impl Fixture {
    fn open(root: &Path) -> Self {
        let store = MemoryStoreHandle::open(
            StoreBackendConfig::sqlite(
                root.join("memory.sqlite3"),
                support::host_production_profile(),
            )
            .unwrap(),
        )
        .unwrap();
        let clock = Arc::new(Clock(AtomicU64::new(NOW)));
        let registry = two_agent_registry();
        let runtime = Arc::new(
            MemoryRuntime::builder()
                .identity(MemoryIdentity::new("agent-a", "owner-shared").unwrap())
                .scope(MemoryScope::new("desktop.embedded", "shared-chat").unwrap())
                .store(store.clone())
                .subject_registry(registry.clone())
                .subject_id(default_agent_subject_id("agent-a"))
                .clock(clock.clone())
                .build()
                .unwrap(),
        );
        let governor = runtime_for_subject_and_actor(
            store.clone(),
            registry,
            "agent-a",
            &bm_sdk::system_governor_subject_id("owner-shared"),
        );
        Self {
            store,
            runtime,
            governor,
            clock,
        }
    }

    fn start(
        &self,
        limits: MemoryLearningWorkerLimits,
    ) -> (MemoryLearningService, MemoryLearningAttachment) {
        MemoryLearningService::builder(self.runtime.clone())
            .control_authorities(
                self.governor
                    .learning_service_control_authorities()
                    .unwrap(),
            )
            .binding_source(Arc::new(FixtureBindingSource))
            .credential_resolver(Arc::new(MissingCredential))
            .worker_limits(limits)
            .start()
            .unwrap()
    }

    fn cycles(&self, service: &MemoryLearningService) -> u64 {
        service
            .status(MemoryLearningServiceStatusRequest {
                authority: self.governor.learning_service_status_authority().unwrap(),
            })
            .unwrap()
            .cycles
    }

    fn observe_idle(&self, service: &MemoryLearningService, label: &str) {
        wait_for("initial discovery", || self.cycles(service) > 0);
        let before = self.cycles(service);
        let sql = trace::sample(WINDOW);
        let cycles = self.cycles(service) - before;
        eprintln!("{label}: {WINDOW:?}, {cycles} cycles, {sql:?}");
        assert_eq!(sql.statements, 0, "{label} must sleep between deadlines");
        assert_eq!(cycles, 0, "{label} must not poll the queue");
    }
}

struct MissingCredential;

impl GovernanceCredentialResolver for MissingCredential {
    fn resolve(
        &self,
        _: &GovernanceCredentialRequest,
    ) -> bm_sdk::Result<ResolvedGovernanceCredential> {
        Err(bm_sdk::Error::config(
            "governance_credential_missing",
            "fixture credential unavailable",
        ))
    }
}

struct FixtureBindingSource;

impl FixtureBindingSource {
    fn binding() -> GovernanceProviderBinding {
        GovernanceProviderBinding {
            source_owner_id: "fixture".into(),
            source_config_id: "local".into(),
            source_revision: 1,
            protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
            endpoint: "http://127.0.0.1:1/v1".into(),
            model_id: "fixture-model".into(),
            credential_reference: Some("fixture-credential".into()),
            request_timeout_ms: 1_000,
            max_input_tokens: 2_048,
            max_output_tokens: 512,
            provider_permission_generation: 1,
        }
    }
}

impl GovernanceBindingSource for FixtureBindingSource {
    fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
        Ok(Some(Self::binding()))
    }

    fn with_current_binding(
        &self,
        operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
    ) -> bm_sdk::Result<()> {
        operation(Some(Self::binding()))
    }
}

fn install_binding(runtime: &MemoryRuntime) {
    let binding = FixtureBindingSource::binding();
    runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: binding.source_owner_id,
            source_config_id: binding.source_config_id,
            source_revision: binding.source_revision,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            endpoint: binding.endpoint,
            model_id: binding.model_id,
            credential_reference: binding.credential_reference,
            request_timeout_ms: binding.request_timeout_ms,
            max_input_tokens: binding.max_input_tokens as u64,
            max_output_tokens: binding.max_output_tokens as u64,
            provider_permission_generation: binding.provider_permission_generation,
        })
        .unwrap();
}

fn enqueue(runtime: &MemoryRuntime, turn_id: &str) -> String {
    let mut request = finalize_request();
    request.turn.subject = runtime.subject_id().into();
    request.turn.turn_id = turn_id.into();
    runtime
        .finalize_turn(request)
        .unwrap()
        .memory_consolidation
        .job_id
        .unwrap()
}

fn job(runtime: &MemoryRuntime, id: &str) -> PostTurnGovernanceJob {
    runtime
        .governance_job_status(MemoryGovernanceJobStatusRequest { job_id: id.into() })
        .unwrap()
        .job
}

fn worker_claimed(runtime: &MemoryRuntime, id: &str, previous_epoch: u64) -> bool {
    let current = job(runtime, id);
    current.lease_epoch > previous_epoch
        && matches!(
            current.status,
            PostTurnGovernanceJobStatusV2::BlockedCapability
                | PostTurnGovernanceJobStatusV2::BlockedConfiguration
        )
}

enum SeedPort {
    ServiceUnavailable,
    ExitAfterClaim,
}

impl GovernanceExecutionPort for SeedPort {
    fn execute(
        &mut self,
        _: &AuthorizedGovernanceEnvelope,
        _: &ImmutableGovernanceExecutionBinding,
        _: &GovernanceEgressAuthority,
        _: &mut dyn GovernanceExecutionOperation,
    ) -> Result<(), GovernanceExecutionPortFailure> {
        match self {
            Self::ServiceUnavailable => Err(GovernanceExecutionPortFailure::Other(
                bm_sdk::Error::http("fixture_provider", 503),
            )),
            Self::ExitAfterClaim => std::process::exit(CLAIMED_EXIT),
        }
    }
}

fn seed_claim(fixture: &Fixture, port: &mut SeedPort) {
    MemoryLearningEngine::attach(fixture.runtime.clone())
        .unwrap()
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "initial-worker".into(),
                lease_duration_secs: 4,
            },
            port,
        )
        .unwrap();
}

#[track_caller]
fn wait_for(reason: &str, mut ready: impl FnMut() -> bool) {
    // Well below the default one-minute reconciliation. Polling here only reads
    // test-thread status. It never signals the worker or modifies the queue.
    let end = Instant::now() + Duration::from_secs(12);
    while !ready() {
        assert!(Instant::now() < end, "timed out waiting for {reason}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn empty_and_enqueue(root: &Path) {
    use bm_sdk::{
        LongTermMemoryKind, MemoryCandidateContent, MemoryCandidateSemanticDecision,
        MemoryCandidateSemanticJudgment, MemoryCandidateTarget, MemoryEvidenceAuthority,
        MemoryPrivacyClass, MemorySemanticJudgmentSource, MemorySubjectVisibilityPolicy,
        MemoryWriteCandidate, MemoryWriteRequest,
    };
    let f = Fixture::open(root);
    let (service, _attachment) = f.start(MemoryLearningWorkerLimits::default());
    f.observe_idle(&service, "empty");
    let observations = trace::statements();
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Project,
        topic: "ordinary-write".into(),
    };
    let write = f
        .runtime
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![MemoryWriteCandidate {
                candidate_id: "ordinary-write".into(),
                authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
                target: target.clone(),
                long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
                privacy: MemoryPrivacyClass::SharedWithSubject,
                content: MemoryCandidateContent::Text {
                    topic: "ordinary-write".into(),
                    body: "A project record without a dependent learning job.".into(),
                    keywords: vec![],
                },
                evidence_refs: vec!["shared-chat:ordinary-write".into()],
                canonical_entities: vec![],
                semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                    source: MemorySemanticJudgmentSource::RuntimeGate,
                    decision: MemoryCandidateSemanticDecision::Accept,
                    governed_target: Some(target),
                    reason: "fixture project evidence".into(),
                }),
                governed_evidence_refs: Vec::new(),
            }],
        })
        .unwrap();
    assert_eq!(write.changed, 1);
    f.observe_idle(&service, "ordinary write");
    assert_eq!(
        trace::statements(),
        observations,
        "ordinary commits must not wake the worker"
    );
    let peer = super::runtime_for_subject(f.store.clone(), two_agent_registry(), "agent-b");
    install_binding(&peer);
    let governor = runtime_for_subject_and_actor(
        f.store.clone(),
        two_agent_registry(),
        "agent-b",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let peer_attachment = service
        .attach_runtime(
            peer.clone(),
            governor.learning_service_control_authorities().unwrap(),
        )
        .unwrap();
    // Both attachments must have consumed the attach notification before the
    // enqueue. The peer's own commit then wakes the sleeping service.
    let peer_authority = peer.learning_attachment_status_authority().unwrap();
    wait_for("peer discovery", || {
        peer_attachment
            .status(MemoryLearningAttachmentStatusRequest {
                authority: peer_authority.clone(),
            })
            .unwrap()
            .reason
            == "no_due_learning_job"
    });
    let first_subject_reads = trace::first_subject_index_reads();
    let id = enqueue(&peer, "enqueue-after-idle");
    wait_for("committed peer enqueue to be claimed", || {
        worker_claimed(&peer, &id, 0)
    });
    assert_eq!(
        trace::first_subject_index_reads(),
        first_subject_reads,
        "one subject's commit must not rescan an idle peer"
    );
    service
        .shutdown(Instant::now() + Duration::from_secs(3))
        .unwrap();
    let wakes = Arc::new(WakeCount::default());
    peer.register_learning_wake_sink(wakes.clone());
    install_binding(&peer);
    assert_eq!(
        wakes.0.load(Ordering::SeqCst),
        0,
        "the same binding is already installed"
    );
    assert_eq!(enqueue(&peer, "enqueue-after-idle"), id);
    assert_eq!(
        wakes.0.load(Ordering::SeqCst),
        0,
        "finalizing the same turn again adds no work"
    );
}

fn pending_deadline(root: &Path, stage: &str) {
    let f = Fixture::open(root);
    install_binding(&f.runtime);
    let id_file = root.join("claimed-job");
    let (id, before, deadline) = if stage == "reopen" {
        let id = std::fs::read_to_string(id_file).unwrap();
        let before = job(&f.runtime, &id);
        assert_eq!(before.status, PostTurnGovernanceJobStatusV2::Leased);
        assert_eq!(before.lease_owner.as_deref(), Some("initial-worker"));
        let deadline = before.lease_until.unwrap();
        (id, before, deadline)
    } else {
        let id = enqueue(&f.runtime, "durable-deadline");
        if stage == "abandon" {
            std::fs::write(id_file, &id).unwrap();
            seed_claim(&f, &mut SeedPort::ExitAfterClaim);
            panic!("child must exit from the provider after committing its lease");
        }
        seed_claim(&f, &mut SeedPort::ServiceUnavailable);
        let before = job(&f.runtime, &id);
        assert_eq!(before.status, PostTurnGovernanceJobStatusV2::RetryWaiting);
        let deadline = before.next_attempt_at.unwrap();
        (id, before, deadline)
    };
    assert!(deadline > NOW);
    let (service, attachment) = f.start(MemoryLearningWorkerLimits::default());
    f.observe_idle(&service, stage);
    assert_eq!(job(&f.runtime, &id), before);
    if stage == "retry" {
        // An unrelated notification one second before eligibility must only
        // re-read scheduling metadata. The lease-restart case has no notifications.
        f.clock.0.store(deadline - 1, Ordering::SeqCst);
        let completed = f.cycles(&service);
        attachment.wake().unwrap();
        wait_for("explicit rediscovery", || f.cycles(&service) > completed);
    }
    assert_eq!(
        trace::job_body_reads(),
        0,
        "the durable index supplies a future deadline without reading its job body"
    );
    // Advancing the SDK clock does not notify the service. Only the deadline
    // discovered from the persistent row may wake it before reconciliation.
    f.clock.0.store(deadline, Ordering::SeqCst);
    wait_for("durable deadline to trigger a fresh claim", || {
        worker_claimed(&f.runtime, &id, before.lease_epoch)
    });
    assert!(
        trace::job_body_reads() > 0,
        "a due claim must read the persisted job"
    );
    service
        .shutdown(Instant::now() + Duration::from_secs(3))
        .unwrap();
}

struct TestRoot(PathBuf);

impl Drop for TestRoot {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn run_child(root: &Path, test_name: &str, stage: &str, exit_code: i32) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("sqlite_scheduling::{test_name}"),
            "--nocapture",
        ])
        .env(ROOT_ENV, root)
        .env(STAGE_ENV, stage)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(exit_code), "child stage {stage}");
    if exit_code == 0 {
        std::fs::remove_file(root.join(format!("{stage}.passed")))
            .expect("the exact child test must have run to completion");
    }
}

fn run_in_children(test_name: &str, stages: &[(&str, i32)], exercise: impl FnOnce(&Path, &str)) {
    if let Some(root) = std::env::var_os(ROOT_ENV) {
        trace::install();
        let stage = std::env::var(STAGE_ENV).unwrap();
        let root = Path::new(&root);
        exercise(root, &stage);
        std::fs::write(root.join(format!("{stage}.passed")), []).unwrap();
        return;
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = TestRoot(std::env::temp_dir().join(format!(
        "bm-entry-scheduling-{test_name}-{}-{nonce}",
        std::process::id()
    )));
    std::fs::create_dir(&root.0).unwrap();
    for (stage, exit_code) in stages {
        run_child(&root.0, test_name, stage, *exit_code);
    }
}

#[test]
fn empty_sqlite_does_no_work_until_committed_enqueue() {
    run_in_children(
        "empty_sqlite_does_no_work_until_committed_enqueue",
        &[("empty", 0)],
        |root, _| empty_and_enqueue(root),
    );
}

#[test]
fn compaction_wakes_learning_only_when_it_commits_a_new_job() {
    use bm_sdk::{
        ConversationKey, MemoryConversationCompactionRequest, MemoryMutationOperationIdentity,
        MemoryMutationOperationKind, MemoryTranscriptCommitRequest,
    };
    const CASE: &str = "compaction_wakes_learning_only_when_it_commits_a_new_job";
    run_in_children(CASE, &[("compaction", 0)], |root, _| {
        let f = Fixture::open(root);
        install_binding(&f.runtime);
        let mut turn = finalize_request().turn;
        turn.subject = f.runtime.subject_id().into();
        f.runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn,
                host_refs: vec![],
            })
            .unwrap();
        let request = |id: &str, request_governance| MemoryConversationCompactionRequest {
            key: ConversationKey::new(
                f.runtime.memory_space_id(),
                "desktop.embedded",
                "conversation-shared",
            )
            .unwrap(),
            through_sequence: 1,
            operation: MemoryMutationOperationIdentity::new(
                id,
                f.runtime.memory_space_id(),
                f.runtime.subject_id(),
                &f.runtime.scoped_runtime().actor_subject_id,
                MemoryMutationOperationKind::ConversationCompaction,
            )
            .unwrap(),
            request_governance,
        };
        let wakes = Arc::new(WakeCount::default());
        f.runtime.register_learning_wake_sink(wakes.clone());
        let before = request("compact-without-learning", false);
        assert!(
            !f.runtime
                .compact_conversation(before)
                .unwrap()
                .governance_requested
        );
        assert_eq!(wakes.0.load(Ordering::SeqCst), 0);
        let (service, attachment) = f.start(MemoryLearningWorkerLimits::default());
        wait_for("initial discovery", || f.cycles(&service) > 0);
        let start = request("compact-learning", true);
        let first = f.runtime.compact_conversation(start.clone()).unwrap();
        assert!(first.governance_requested);
        assert!(!first.replayed);
        let authority = f.runtime.learning_attachment_status_authority().unwrap();
        wait_for("newly committed compaction job to be claimed", || {
            attachment
                .status(MemoryLearningAttachmentStatusRequest {
                    authority: authority.clone(),
                })
                .unwrap()
                .last_job_id
                .is_some_and(|id| worker_claimed(&f.runtime, &id, 0))
        });
        service
            .shutdown(Instant::now() + Duration::from_secs(3))
            .unwrap();
        let observed = wakes.0.load(Ordering::SeqCst);
        assert!(observed > 0);
        assert!(f.runtime.compact_conversation(start).unwrap().replayed);
        let existing = f
            .runtime
            .compact_conversation(request("same-governance-source", true))
            .unwrap();
        assert!(existing.governance_requested);
        assert!(!existing.replayed);
        assert_eq!(
            wakes.0.load(Ordering::SeqCst),
            observed,
            "a replay and a new receipt for an existing job both leave the queue unchanged"
        );
    });
}

#[test]
fn future_retry_is_quiet_and_wakes_at_its_deadline() {
    run_in_children(
        "future_retry_is_quiet_and_wakes_at_its_deadline",
        &[("retry", 0)],
        pending_deadline,
    );
}

#[test]
fn reopened_worker_discovers_an_abandoned_lease_and_reclaims_it_at_expiry() {
    run_in_children(
        "reopened_worker_discovers_an_abandoned_lease_and_reclaims_it_at_expiry",
        &[("abandon", CLAIMED_EXIT), ("reopen", 0)],
        pending_deadline,
    );
}

#[test]
fn reconciliation_discovers_a_commit_from_an_unattached_runtime() {
    const CASE: &str = "reconciliation_discovers_a_commit_from_an_unattached_runtime";
    const FALLBACK_MS: u64 = 1_500;
    run_in_children(CASE, &[("reconcile", 0)], |root, stage| {
        let f = Fixture::open(root);
        install_binding(&f.runtime);
        let id_file = root.join("external-job");
        if stage == "external-write" {
            let id = enqueue(&f.runtime, "no-registered-wake-sink");
            std::fs::write(id_file, id).unwrap();
            return;
        }
        let started = Instant::now();
        let (service, _attachment) = f.start(MemoryLearningWorkerLimits {
            reconciliation_interval_ms: FALLBACK_MS,
            ..MemoryLearningWorkerLimits::default()
        });
        wait_for("initial discovery", || f.cycles(&service) > 0);
        run_child(root, CASE, "external-write", 0);
        let id = std::fs::read_to_string(id_file).unwrap();
        wait_for("unannounced durable change", || {
            worker_claimed(&f.runtime, &id, 0)
        });
        assert!(started.elapsed() >= Duration::from_millis(FALLBACK_MS));
        service
            .shutdown(Instant::now() + Duration::from_secs(3))
            .unwrap();
    });
}

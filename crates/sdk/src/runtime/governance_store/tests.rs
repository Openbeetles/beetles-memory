//! Parity, golden-vector, idempotent-recovery, and Soul-completion tests for `governance_store`.

use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    post_turn_governance_transcript_digest, CanonicalTurnDelta, ConversationKey, ConversationScope,
    IngressKind, MemoryMutationOperationKind, MemoryTurnDeliveryStatus, MemoryTurnProtocol,
    MemoryTurnSource, PostTurnGovernanceAttemptAuthorityV3, PostTurnGovernanceBindingSnapshotV1,
    PostTurnGovernanceDecisionSummaryV1, PostTurnGovernanceErrorClassV2,
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceExecutionBlockAuthorityV1,
    PostTurnGovernanceExecutionBlockReasonV1, PostTurnGovernanceFailureCode,
    PostTurnGovernanceFailureStage, PostTurnGovernanceIdentityV2, PostTurnGovernanceJob,
    PostTurnGovernanceJobStatusV2, PostTurnGovernancePrivacyAuthorityV1,
    PostTurnGovernanceProviderProtocolV1, PostTurnGovernanceScopeIndexV4,
    PostTurnSemanticGovernanceReport, PrivateFactScope, SubjectDescriptor, SubjectRegistry,
    SubjectScopedRuntime, TranscriptAppendIntent, TranscriptAssistantMessage,
    TranscriptInputMessage, TranscriptTurnRecord, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
};

use crate::runtime::governance_store::binding_and_index::{
    ensure_binding_snapshot, governance_completion_transaction_id,
    governance_recovery_intent_digest, governance_recovery_operation_identity,
};
use crate::runtime::governance_store::GovernanceStore;
use crate::runtime::transcript_store::TranscriptStore;
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{Mutation, StoreEventScope};
use crate::storage::MemoryStorage;

fn current_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

fn open_in_memory() -> MemoryStorage {
    MemoryStorage::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).expect("cfg"),
    )
    .expect("open")
}

#[cfg(feature = "sqlite-store")]
fn open_sqlite_wal(label: &str) -> (MemoryStorage, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "bm_gov_s2c1_{label}_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("gov.sqlite3");
    let profile = {
        #[cfg(target_os = "macos")]
        {
            ProfileId::DesktopMacosEmbeddedSdk
        }
        #[cfg(target_os = "windows")]
        {
            ProfileId::DesktopWindowsEmbeddedSdk
        }
        #[cfg(target_os = "linux")]
        {
            ProfileId::ServerLinuxMemoryGateway
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            ProfileId::DesktopLinuxEmbeddedSdk
        }
    };
    let cfg = StoreBackendConfig::sqlite(&db, profile)
        .unwrap()
        .with_sqlite_journal_mode(crate::storage::error::SqliteJournalMode::Wal);
    (MemoryStorage::open(cfg).unwrap(), dir)
}

fn sample_scope(space: &str, subject: &str, conv: &str) -> StoreEventScope {
    StoreEventScope::new("agent-1", "owner-1", "llm.gateway", conv)
        .with_memory_space(space)
        .with_subject(subject)
        .with_conversation(conv)
}

fn sample_private_scope(space: &str, subject: &str) -> PrivateFactScope {
    let mut reg = SubjectRegistry::empty(space);
    reg.upsert_subject(SubjectDescriptor::agent_persona(subject, "Subject"))
        .unwrap();
    let mut rt = SubjectScopedRuntime::single_agent_default(space, "agent-1", None).unwrap();
    rt.memory_space_id = space.to_string();
    rt.mounted_subject_id = subject.to_string();
    rt.actor_subject_id = subject.to_string();
    PrivateFactScope::resolve(&reg, &rt).unwrap()
}

pub(super) fn seed_turn_and_job(
    storage: &MemoryStorage,
    space: &str,
    subject: &str,
    conv: &str,
    turn_id: &str,
    seq: u64,
    now: u64,
) -> (TranscriptTurnRecord, PostTurnGovernanceJob) {
    let tx_store = TranscriptStore::new(storage.clone()).unwrap();
    let delta = CanonicalTurnDelta {
        turn_id: turn_id.into(),
        conversation: ConversationScope {
            channel: "llm.gateway".into(),
            chat_id: conv.into(),
            conversation_id: Some(conv.into()),
        },
        subject: subject.into(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: "llm.gateway".into(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user("hello governance")],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("delivered response"),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    };
    let key = ConversationKey::from_delta(space, &delta).unwrap();
    let mut record = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &key,
        seq,
        &delta,
        Vec::new(),
        None,
        now,
    )
    .unwrap();
    record.source_scope = Some(Box::new(sample_private_scope(space, subject)));
    tx_store
        .append_transcript_intake_atomic(
            &TranscriptAppendIntent {
                record: record.clone(),
                conversation_alias: None,
            },
            None,
            Vec::new(),
            None,
        )
        .unwrap();
    let job = PostTurnGovernanceJob::pending(
        PostTurnGovernanceIdentityV2::new(space, subject, "llm.gateway", conv, conv, turn_id)
            .unwrap(),
        seq,
        post_turn_governance_transcript_digest(&record).unwrap(),
        "sha256:2222222222222222222222222222222222222222222222222222222222222222",
        PostTurnGovernanceExecutionBindingV1::Unbound,
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest:
                "sha256:3333333333333333333333333333333333333333333333333333333333333333"
                    .to_string(),
        },
        Vec::new(),
        0,
        3,
        now,
    )
    .unwrap();
    (record, job)
}

fn sample_binding_snapshot(
    rev: u64,
    perm_gen: u64,
    now: u64,
) -> PostTurnGovernanceBindingSnapshotV1 {
    PostTurnGovernanceBindingSnapshotV1::from_spec(
        bm_core::memory::GovernanceBindingSpecV1 {
            source_owner_id: "owner-1".to_string(),
            source_config_id: "config-1".to_string(),
            source_revision: rev,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            endpoint: "https://api.example.invalid/v1".to_string(),
            model_id: "model-x".to_string(),
            credential_reference: Some("cred-safe".into()),
            request_timeout_ms: 30_000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: perm_gen,
        },
        now,
    )
    .unwrap()
}

fn sample_decision(_now: u64) -> PostTurnGovernanceDecisionSummaryV1 {
    PostTurnGovernanceDecisionSummaryV1::from_semantic_report(&PostTurnSemanticGovernanceReport {
        attempted: true,
        executed: true,
        skipped_reason: None,
        proposal_count: 0,
        accepted_count: 0,
        accepted_candidate_ids: Vec::new(),
        rejected_count: 0,
        deferred_count: 0,
        plane_reports: Vec::new(),
        soul_candidate_handoffs: Vec::new(),
    })
    .unwrap()
}

fn sample_attempt_authority(
    snap: &PostTurnGovernanceBindingSnapshotV1,
    transcript_lifecycle_revision: u64,
) -> PostTurnGovernanceAttemptAuthorityV3 {
    PostTurnGovernanceAttemptAuthorityV3 {
        binding_id: snap.binding_id.clone(),
        binding_revision: snap.binding_revision,
        model_id: snap.spec.model_id.clone(),
        privacy_authority: PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest: format!("sha256:{}", "3".repeat(64)),
        },
        transcript_lifecycle_revision,
        disclosure_authority_digest: format!("sha256:{}", "4".repeat(64)),
    }
}

fn run_lifecycle_parity(storage: MemoryStorage) {
    let now = current_secs().max(2000);
    let budget = storage.runtime_budget(now);
    let gov = GovernanceStore::new(storage.clone());
    let scope = sample_scope("space-g", "subj-g", "conv-g");

    // 1. Reconcile two turns + jobs atomically
    let (rec1, job1) = seed_turn_and_job(&storage, "space-g", "subj-g", "conv-g", "t-1", 1, now);
    let created = gov
        .reconcile_governance_intents(
            scope.clone(),
            &budget,
            std::slice::from_ref(&job1),
            &rec1,
            now,
        )
        .expect("reconcile t-1");
    assert_eq!(created, 1);
    assert!(gov
        .reconcile_governance_intents(scope.clone(), &budget, &[job1.clone()], &rec1, now + 1)
        .is_err());

    // 2. Ensure binding snapshot & idempotent re-ensure
    let snap1 = sample_binding_snapshot(1, 1, now);
    let stored = ensure_binding_snapshot(&storage, &budget, &snap1, now).expect("ensure binding");
    assert_eq!(stored.canonical_digest, snap1.canonical_digest);
    let re_ensured =
        ensure_binding_snapshot(&storage, &budget, &snap1, now + 1).expect("re-ensure");
    assert_eq!(re_ensured.canonical_digest, snap1.canonical_digest);

    let auth = sample_attempt_authority(&snap1, 1);

    // 3. claim -> renew -> yield -> claim -> release_for_shutdown -> claim -> block_claimed
    let claimed1 = gov
        .claim_governance_job(
            &budget,
            &job1.job_id,
            "worker-1",
            now + 60,
            auth.clone(),
            now,
        )
        .expect("claim 1");
    assert_eq!(claimed1.status, PostTurnGovernanceJobStatusV2::Leased);
    let renewed = gov
        .renew_governance_job_lease(
            &budget,
            &job1.job_id,
            "worker-1",
            claimed1.lease_epoch,
            now + 120,
            now + 5,
        )
        .expect("renew");
    assert_eq!(renewed.lease_until, Some(now + 120));

    let yielded = gov
        .yield_claimed_governance_job(
            &budget,
            &job1.job_id,
            "worker-1",
            renewed.lease_epoch,
            5,
            now + 6,
        )
        .expect("yield");
    assert_eq!(yielded.status, PostTurnGovernanceJobStatusV2::Pending);

    let claimed2 = gov
        .claim_governance_job(
            &budget,
            &job1.job_id,
            "worker-2",
            now + 120,
            auth.clone(),
            now + 15,
        )
        .expect("claim 2");
    assert!(gov
        .release_claimed_governance_job_for_shutdown(
            &budget,
            &job1.job_id,
            "worker-2",
            claimed2.lease_epoch,
            now + 16
        )
        .expect("shutdown release"));

    let claimed3 = gov
        .claim_governance_job(
            &budget,
            &job1.job_id,
            "worker-3",
            now + 180,
            auth.clone(),
            now + 20,
        )
        .expect("claim 3");
    let cred_ref = format!("sha256:{}", "5".repeat(64));
    let blocked = gov
        .block_claimed_governance_job(
            &budget,
            &job1.job_id,
            "worker-3",
            claimed3.lease_epoch,
            PostTurnGovernanceJobStatusV2::BlockedConfiguration,
            PostTurnGovernanceExecutionBlockReasonV1::CredentialMissing.as_str(),
            Some(
                PostTurnGovernanceExecutionBlockAuthorityV1::exact_binding_block(
                    &claimed3.execution_binding,
                    Some(cred_ref.clone()),
                    PostTurnGovernanceExecutionBlockReasonV1::CredentialMissing,
                    Some(1),
                    None,
                    now + 21,
                )
                .unwrap(),
            ),
            now + 21,
        )
        .expect("block_claimed");
    assert_eq!(
        blocked.status,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration
    );

    // 4. Credential recovery: first commit (replayed=false), exact replay (replayed=true), divergent conflict (Err)
    let rec_ok = gov
        .resume_governance_job_for_credential(
            scope.clone(),
            &budget,
            &job1.job_id,
            &cred_ref,
            2,
            "op-cred-1",
            "subj-g",
            now + 22,
        )
        .expect("credential resume");
    assert!(!rec_ok.replayed);
    let rec_replay = gov
        .resume_governance_job_for_credential(
            scope.clone(),
            &budget,
            &job1.job_id,
            &cred_ref,
            2,
            "op-cred-1",
            "subj-g",
            now + 23,
        )
        .expect("credential replay");
    assert!(rec_replay.replayed);
    assert!(gov
        .governance_recovery_operation_was_committed(
            &blocked,
            "op-cred-1",
            "subj-g",
            MemoryMutationOperationKind::GovernanceCredentialRecovery,
            &cred_ref,
            2,
        )
        .unwrap());
    let div_err = gov
        .resume_governance_job_for_credential(
            scope.clone(),
            &budget,
            &job1.job_id,
            &cred_ref,
            3,
            "op-cred-1",
            "subj-g",
            now + 24,
        )
        .unwrap_err();
    assert!(
        div_err
            .to_string()
            .contains("recovery operation id reused with divergent intent"),
        "unexpected conflict message: {div_err}"
    );

    // 5. Claim -> complete_governance_job_with_memory_plan (+ protected negative + same-receipt replay)
    let claimed4 = gov
        .claim_governance_job(
            &budget,
            &job1.job_id,
            "worker-4",
            now + 240,
            auth.clone(),
            now + 25,
        )
        .expect("claim 4");
    let mem_mut = vec![Mutation::PutJson {
        namespace: "world_sense".into(),
        key: "gov-fact-1".into(),
        value: serde_json::json!({"ok": true}),
    }];
    // Attempting to mutate governance namespace via memory plan MUST fail
    assert!(gov
        .complete_governance_job_with_memory_plan(
            &budget,
            &job1.job_id,
            "worker-4",
            claimed4.lease_epoch,
            sample_decision(now + 26),
            vec![Mutation::PutJson {
                namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.into(),
                key: "evil".into(),
                value: serde_json::json!({}),
            }],
            Vec::new(),
            now + 26,
        )
        .is_err());
    let done = gov
        .complete_governance_job_with_memory_plan(
            &budget,
            &job1.job_id,
            "worker-4",
            claimed4.lease_epoch,
            sample_decision(now + 26),
            mem_mut.clone(),
            Vec::new(),
            now + 26,
        )
        .expect("complete memory plan");
    assert_eq!(done.status, PostTurnGovernanceJobStatusV2::Succeeded);
    assert_eq!(
        storage.get_json("world_sense", "gov-fact-1").unwrap(),
        Some(serde_json::json!({"ok": true}))
    );
    let done_replay = gov
        .complete_governance_job_with_memory_plan(
            &budget,
            &job1.job_id,
            "worker-4",
            claimed4.lease_epoch,
            sample_decision(now + 26),
            mem_mut,
            Vec::new(),
            now + 26,
        )
        .expect("complete idempotent replay");
    assert_eq!(done_replay.receipt, done.receipt);

    // 6. Second job: retry -> block -> permission resume -> dead_letter & cancel terminal index cleanup
    let budget = storage.runtime_budget(current_secs());
    let (rec2, job2) =
        seed_turn_and_job(&storage, "space-g", "subj-g", "conv-g", "t-2", 2, now + 30);
    gov.reconcile_governance_intents(scope.clone(), &budget, &[job2.clone()], &rec2, now + 30)
        .expect("reconcile t-2");
    let c2 = gov
        .claim_governance_job(
            &budget,
            &job2.job_id,
            "w-2",
            now + 300,
            auth.clone(),
            now + 31,
        )
        .expect("claim t-2");
    let r2 = gov
        .retry_governance_job(
            &budget,
            &job2.job_id,
            "w-2",
            c2.lease_epoch,
            PostTurnGovernanceErrorClassV2::Timeout,
            PostTurnGovernanceFailureStage::RequestSend,
            PostTurnGovernanceFailureCode::RequestSendFailed,
            now + 32,
        )
        .expect("retry t-2");
    assert_eq!(r2.status, PostTurnGovernanceJobStatusV2::RetryWaiting);
    let b2 = gov
        .block_governance_job(
            &budget,
            &job2.job_id,
            PostTurnGovernanceJobStatusV2::BlockedPolicy,
            PostTurnGovernanceExecutionBlockReasonV1::ProviderPermissionDenied.as_str(),
            Some(
                PostTurnGovernanceExecutionBlockAuthorityV1::exact_binding_block(
                    &r2.execution_binding,
                    None,
                    PostTurnGovernanceExecutionBlockReasonV1::ProviderPermissionDenied,
                    None,
                    Some(1),
                    now + 33,
                )
                .unwrap(),
            ),
            now + 33,
        )
        .expect("block policy");
    assert_eq!(b2.status, PostTurnGovernanceJobStatusV2::BlockedPolicy);
    let p2 = gov
        .resume_governance_job_for_provider_permission(
            scope,
            &budget,
            &job2.job_id,
            &snap1.binding_id,
            snap1.binding_revision,
            2,
            "op-perm-1",
            "subj-g",
            now + 34,
        )
        .expect("permission resume");
    assert!(!p2.replayed);
    let c3 = gov
        .claim_governance_job(&budget, &job2.job_id, "w-3", now + 360, auth, now + 35)
        .expect("claim t-2 again");
    let dl = gov
        .dead_letter_governance_job(
            &budget,
            &job2.job_id,
            "w-3",
            c3.lease_epoch,
            PostTurnGovernanceErrorClassV2::SchemaViolation,
            PostTurnGovernanceFailureStage::ModelResponseDecode,
            PostTurnGovernanceFailureCode::InvalidItemSchema,
            "bad output",
            now + 36,
        )
        .expect("dead letter");
    assert_eq!(dl.status, PostTurnGovernanceJobStatusV2::DeadLetter);

    // Scope index has 0 active jobs and 2 recent terminal jobs.
    let idx: PostTurnGovernanceScopeIndexV4 = storage
        .get_json(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            &job1.scope_index_key,
        )
        .unwrap()
        .map(|v| serde_json::from_value(v).unwrap())
        .unwrap();
    assert!(idx.active_jobs.is_empty());
    assert_eq!(idx.recent_terminal_jobs.len(), 2);

    // 7. Cancel on third job directly
    let budget = storage.runtime_budget(current_secs());
    let (rec3, job3) =
        seed_turn_and_job(&storage, "space-g", "subj-g", "conv-g", "t-3", 3, now + 40);
    gov.reconcile_governance_intents(
        sample_scope("space-g", "subj-g", "conv-g"),
        &budget,
        &[job3.clone()],
        &rec3,
        now + 40,
    )
    .unwrap();
    let cancelled = gov
        .cancel_governance_job(&budget, &job3.job_id, "user_deleted_turn", now + 41)
        .unwrap();
    assert_eq!(cancelled.status, PostTurnGovernanceJobStatusV2::Cancelled);
}

#[test]
fn governance_golden_vectors_match_independent_python() {
    assert_eq!(
        governance_completion_transaction_id("job-1", 3).unwrap(),
        "sha256:8f7a9b6baf9f46b144964de62771885c06d4c11ee012905636c085c5b8d1294e"
    );
    assert_eq!(
        governance_recovery_intent_digest(
            "job-1",
            MemoryMutationOperationKind::GovernanceCredentialRecovery,
            "cred-safe",
            2,
        )
        .unwrap(),
        "sha256:81595add91ceebec17dc0944dd3bb074470cb04f889957374d74cd788c01b578"
    );
    assert_eq!(
        governance_recovery_intent_digest(
            "job-1",
            MemoryMutationOperationKind::GovernanceProviderPermissionRecovery,
            "bind-1",
            5,
        )
        .unwrap(),
        "sha256:183a678551c97ac1889dafa884b1d87ebc8a6590d2cc2867ef71f7e534be07d3"
    );
    let dummy_job = PostTurnGovernanceJob::pending(
        PostTurnGovernanceIdentityV2::new("sp", "sb", "ch", "c1", "c1", "t1").unwrap(),
        1,
        "sha256:2222222222222222222222222222222222222222222222222222222222222222",
        "sha256:2222222222222222222222222222222222222222222222222222222222222222",
        PostTurnGovernanceExecutionBindingV1::Unbound,
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest:
                "sha256:3333333333333333333333333333333333333333333333333333333333333333"
                    .to_string(),
        },
        Vec::new(),
        0,
        3,
        1000,
    )
    .unwrap();
    let mut job_with_id = dummy_job;
    job_with_id.job_id = "job-1".into();
    let id = governance_recovery_operation_identity(
        &job_with_id,
        "op-1",
        "sb",
        MemoryMutationOperationKind::GovernanceCredentialRecovery,
    )
    .unwrap();
    assert_eq!(
        id.operation_id_digest(),
        "sha256:e9eafab7055b4447e5abf5c9bb93eb8dfb1001eacfa48ed296fc4956b9936e9a"
    );
}

#[test]
fn governance_store_in_memory_full_parity() {
    run_lifecycle_parity(open_in_memory());
}

#[cfg(feature = "sqlite-store")]
#[test]
fn governance_store_sqlite_wal_full_parity() {
    let (storage, dir) = open_sqlite_wal("parity");
    run_lifecycle_parity(storage);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "sqlite-store")]
#[test]
fn governance_store_sqlite_delete_strict_recovery_no_deadlock() {
    let dir = std::env::temp_dir().join(format!(
        "bm-gov-store-strict-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("gov_strict.sqlite3");
    let profile = {
        #[cfg(target_os = "macos")]
        {
            ProfileId::DesktopMacosEmbeddedSdk
        }
        #[cfg(target_os = "windows")]
        {
            ProfileId::DesktopWindowsEmbeddedSdk
        }
        #[cfg(target_os = "linux")]
        {
            ProfileId::ServerLinuxMemoryGateway
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            ProfileId::DesktopLinuxEmbeddedSdk
        }
    };
    let cfg = StoreBackendConfig::sqlite(&db, profile)
        .unwrap()
        .with_sqlite_journal_mode(crate::storage::error::SqliteJournalMode::DeleteStrict);
    let storage = MemoryStorage::open(cfg).unwrap();
    let now = current_secs().max(2000);
    let budget = storage.runtime_budget(now);
    let gov = GovernanceStore::new(storage.clone());
    let scope = sample_scope("space-ds", "subj-ds", "conv-ds");
    let (rec, job) = seed_turn_and_job(&storage, "space-ds", "subj-ds", "conv-ds", "t-ds", 1, now);
    gov.reconcile_governance_intents(scope.clone(), &budget, &[job.clone()], &rec, now)
        .unwrap();
    let snap = sample_binding_snapshot(1, 1, now);
    ensure_binding_snapshot(&storage, &budget, &snap, now).unwrap();
    let auth = sample_attempt_authority(&snap, 1);
    let claimed = gov
        .claim_governance_job(&budget, &job.job_id, "worker-ds", now + 60, auth, now)
        .unwrap();
    let cred_ref = format!("sha256:{}", "6".repeat(64));
    gov.block_claimed_governance_job(
        &budget,
        &job.job_id,
        "worker-ds",
        claimed.lease_epoch,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration,
        PostTurnGovernanceExecutionBlockReasonV1::CredentialMissing.as_str(),
        Some(
            PostTurnGovernanceExecutionBlockAuthorityV1::exact_binding_block(
                &claimed.execution_binding,
                Some(cred_ref.clone()),
                PostTurnGovernanceExecutionBlockReasonV1::CredentialMissing,
                Some(1),
                None,
                now + 1,
            )
            .unwrap(),
        ),
        now + 1,
    )
    .unwrap();
    // Initial recovery, exact idempotent replay, and divergent-intent conflict must all complete
    // without self-deadlocking on DeleteStrict's non-reentrant writer mutex.
    let first = gov
        .resume_governance_job_for_credential(
            scope.clone(),
            &budget,
            &job.job_id,
            &cred_ref,
            2,
            "op-ds-1",
            "subj-ds",
            now + 2,
        )
        .unwrap();
    assert!(!first.replayed);
    let replay = gov
        .resume_governance_job_for_credential(
            scope.clone(),
            &budget,
            &job.job_id,
            &cred_ref,
            2,
            "op-ds-1",
            "subj-ds",
            now + 3,
        )
        .unwrap();
    assert!(replay.replayed);
    let conflict = gov
        .resume_governance_job_for_credential(
            scope,
            &budget,
            &job.job_id,
            &cred_ref,
            3,
            "op-ds-1",
            "subj-ds",
            now + 4,
        )
        .unwrap_err();
    assert!(
        conflict
            .to_string()
            .contains("recovery operation id reused with divergent intent"),
        "unexpected conflict message: {conflict}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn governance_scope_keys_page_finds_canonical_subject_scopes() {
    let storage = open_in_memory();
    let gov = GovernanceStore::new(storage.clone());
    let now = current_secs();
    let cli_id = PostTurnGovernanceIdentityV2::new(
        "space-sw", "subj-sw", "cli", "chat-cli", "chat-cli", "t1",
    )
    .unwrap();
    let web_id = PostTurnGovernanceIdentityV2::new(
        "space-sw", "subj-sw", "web", "chat-web", "chat-web", "t2",
    )
    .unwrap();
    let other_id = PostTurnGovernanceIdentityV2::new(
        "space-sw",
        "subj-other",
        "web",
        "chat-web",
        "chat-web",
        "t3",
    )
    .unwrap();
    let mut batch = crate::storage::types::WriteBatch::new("seed-scope-keys");
    for id in [&cli_id, &web_id, &other_id] {
        let index = PostTurnGovernanceScopeIndexV4::empty(id, now);
        batch = batch.with_mutation(Mutation::PutJson {
            namespace: POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
            key: id.scope_id(),
            value: serde_json::to_value(&index).unwrap(),
        });
    }
    storage.commit(batch).unwrap();

    let found = gov
        .governance_scope_keys_page("space-sw", "subj-sw", None, 10)
        .unwrap();
    let mut expected = vec![cli_id.scope_id(), web_id.scope_id()];
    expected.sort();
    assert_eq!(found, expected);
}

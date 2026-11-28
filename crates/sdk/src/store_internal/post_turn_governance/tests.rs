use crate::store_internal::subject_soul::tests::unseeded_plan_for_scope;
use crate::store_internal::subject_soul::SubjectSoulStoreMutationOutcome;
use crate::store_internal::{StoreBackendConfig, StoreCapacityBudget, StorePlatform};
use crate::{MemoryStoreEventKind, ProfileId, StoreEventScope, StoreMutation};
use bm_core::memory::{
    PostTurnGovernanceAttemptAuthorityV3, PostTurnGovernanceBindingSnapshotV1,
    PostTurnGovernanceDecisionSummaryV1, PostTurnGovernanceErrorClassV2,
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceFailureCode,
    PostTurnGovernanceFailureStage, PostTurnGovernanceIdentityV2, PostTurnGovernanceJob,
    PostTurnGovernanceJobStatusV2, PostTurnGovernancePrivacyAuthorityV1,
    PostTurnGovernanceProviderProtocolV1, PostTurnSemanticGovernanceReport,
    SubjectSoulReadOutcomeV1, SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1,
    SubjectSoulReadViewV1, POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
};

use super::{
    claim_governance_job, complete_governance_job_with_memory_plan,
    complete_governance_job_with_subject_soul_plan, dead_letter_governance_job,
    ensure_binding_snapshot, ensure_governance_intent, read_job, read_scope_index,
    retry_governance_job,
};

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock")
        .as_secs()
}

fn pending_job(platform: &StorePlatform, now_secs: u64) -> PostTurnGovernanceJob {
    use bm_core::memory::{
        CanonicalTurnDelta, ConversationKey, ConversationScope, ConversationTranscriptStore,
        IngressKind, MemoryTurnDeliveryStatus, MemoryTurnProtocol, MemoryTurnSource,
        TranscriptInputMessage, TranscriptTurnRecord,
    };
    let delta = CanonicalTurnDelta {
        turn_id: "turn:atomic".into(),
        conversation: ConversationScope {
            channel: "llm.gateway".into(),
            chat_id: "chat:atomic".into(),
            conversation_id: Some("conversation:atomic".into()),
        },
        subject: "subject:atomic".into(),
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
        input_messages: vec![TranscriptInputMessage::user("Synthetic governance source")],
        assistant_messages: vec![bm_core::memory::TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("Synthetic delivered answer"),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    };
    let record = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &ConversationKey::from_delta("space:atomic", &delta).expect("canonical source key"),
        1,
        &delta,
        Vec::new(),
        None,
        now_secs,
    )
    .expect("canonical source transcript");
    platform
        .append_turn(&record)
        .expect("commit real source transcript");
    PostTurnGovernanceJob::pending(
        PostTurnGovernanceIdentityV2::new(
            "space:atomic",
            "subject:atomic",
            "llm.gateway",
            "chat:atomic",
            "conversation:atomic",
            "turn:atomic",
        )
        .expect("identity"),
        1,
        bm_core::memory::post_turn_governance_transcript_digest(&record)
            .expect("canonical governance transcript digest"),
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
        now_secs,
    )
    .expect("pending job")
}

fn scope() -> StoreEventScope {
    StoreEventScope::new("agent:atomic", "owner:atomic", "llm.gateway", "chat:atomic")
        .with_memory_space("space:atomic")
        .with_subject("subject:atomic")
        .with_conversation("conversation:atomic")
}

fn authority(
    platform: &StorePlatform,
    budget: &crate::RuntimeBudgetReport,
    now_secs: u64,
) -> PostTurnGovernanceAttemptAuthorityV3 {
    let snapshot = PostTurnGovernanceBindingSnapshotV1::new(
        "owner:atomic",
        "config:atomic",
        1,
        PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
        "https://governance.invalid/v1",
        "model:atomic",
        None,
        30_000,
        4_096,
        1_024,
        1,
        now_secs,
    )
    .expect("binding snapshot");
    let snapshot = ensure_binding_snapshot(platform, scope(), budget, &snapshot, now_secs)
        .expect("install binding snapshot");
    PostTurnGovernanceAttemptAuthorityV3 {
        binding_id: snapshot.binding_id,
        binding_revision: snapshot.binding_revision,
        model_id: snapshot.model_id,
        privacy_authority: PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest:
                "sha256:3333333333333333333333333333333333333333333333333333333333333333"
                    .to_string(),
        },
        transcript_lifecycle_revision: 1,
        disclosure_authority_digest:
            "sha256:5555555555555555555555555555555555555555555555555555555555555555".to_string(),
    }
}

fn decision_summary() -> PostTurnGovernanceDecisionSummaryV1 {
    PostTurnGovernanceDecisionSummaryV1::from_semantic_report(
        &PostTurnSemanticGovernanceReport::skipped("synthetic no-candidate completion"),
    )
    .expect("decision summary")
}

#[test]
fn completion_commits_memory_terminal_job_and_index_in_one_transaction() {
    let platform = StorePlatform::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).expect("store config"),
    )
    .expect("store");
    let now_secs = now_secs();
    let budget = platform.current_runtime_budget(now_secs);
    let pending = pending_job(&platform, now_secs);
    ensure_governance_intent(&platform, scope(), &budget, &pending, now_secs)
        .expect("ensure intent");
    let leased = claim_governance_job(
        &platform,
        scope(),
        &budget,
        &pending.job_id,
        "worker:atomic",
        now_secs + 60,
        authority(&platform, &budget, now_secs),
        now_secs,
    )
    .expect("claim");
    let memory_event = crate::MemoryStoreEvent::new(
        "governance-memory-event:atomic",
        MemoryStoreEventKind::MemoryWrite,
        scope(),
        now_secs + 1,
    )
    .with_plane("post_turn_memory")
    .with_record_key("atomic-memory-plan");
    let mutations = vec![StoreMutation::AppendEvent {
        event: Box::new(memory_event.clone()),
    }];
    let preconditions = Vec::new();

    let completed = complete_governance_job_with_memory_plan(
        &platform,
        scope(),
        &budget,
        &leased.job_id,
        "worker:atomic",
        leased.lease_epoch,
        decision_summary(),
        mutations.clone(),
        preconditions.clone(),
        Vec::new(),
        now_secs + 1,
    )
    .expect("atomic complete");
    assert_eq!(completed.status, PostTurnGovernanceJobStatusV2::Succeeded);
    assert!(completed.receipt.is_some());
    assert_eq!(
        read_job(&platform, &completed.job_id)
            .expect("read job")
            .expect("job"),
        completed
    );
    let index = read_scope_index(&platform, &completed.scope_index_key)
        .expect("read index")
        .expect("index");
    assert!(index.active_jobs.is_empty());
    assert!(platform
        .read_events()
        .expect("memory events")
        .iter()
        .any(|event| event.event_id == memory_event.event_id));

    let duplicate = complete_governance_job_with_memory_plan(
        &platform,
        scope(),
        &budget,
        &completed.job_id,
        "worker:atomic",
        leased.lease_epoch,
        decision_summary(),
        mutations,
        preconditions,
        Vec::new(),
        now_secs + 2,
    )
    .expect("idempotent complete");
    assert_eq!(duplicate.receipt, completed.receipt);
    assert!(
        platform
            .read_json_docs_by_keys(
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                &[completed.scope_index_key]
            )
            .expect("index doc")
            .len()
            == 1
    );
}

#[test]
fn failure_diagnostic_survives_retry_and_dead_letter_without_raw_error() {
    let platform = StorePlatform::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).expect("store config"),
    )
    .expect("store");
    let now_secs = now_secs();
    let budget = platform.current_runtime_budget(now_secs);
    let pending = pending_job(&platform, now_secs);
    ensure_governance_intent(&platform, scope(), &budget, &pending, now_secs)
        .expect("ensure intent");
    let leased = claim_governance_job(
        &platform,
        scope(),
        &budget,
        &pending.job_id,
        "worker:atomic",
        now_secs + 60,
        authority(&platform, &budget, now_secs),
        now_secs,
    )
    .expect("claim");
    let retry = retry_governance_job(
        &platform,
        scope(),
        &budget,
        &leased.job_id,
        "worker:atomic",
        leased.lease_epoch,
        PostTurnGovernanceErrorClassV2::ServiceUnavailable,
        PostTurnGovernanceFailureStage::ResponseBodyRead,
        PostTurnGovernanceFailureCode::ResponseBodyReadFailed,
        now_secs + 1,
    )
    .expect("retry with safe diagnostic");
    assert_eq!(retry.status, PostTurnGovernanceJobStatusV2::RetryWaiting);
    assert_eq!(
        retry.last_failure_stage,
        Some(PostTurnGovernanceFailureStage::ResponseBodyRead)
    );
    assert_eq!(
        retry.last_failure_code,
        Some(PostTurnGovernanceFailureCode::ResponseBodyReadFailed)
    );
    assert_eq!(
        read_job(&platform, &retry.job_id).expect("read retry"),
        Some(retry.clone())
    );
    let next_at = retry.next_attempt_at.expect("retry scheduled");
    let leased_again = claim_governance_job(
        &platform,
        scope(),
        &budget,
        &retry.job_id,
        "worker:atomic",
        next_at + 60,
        authority(&platform, &budget, now_secs),
        next_at,
    )
    .expect("second claim");
    let dead = dead_letter_governance_job(
        &platform,
        scope(),
        &budget,
        &leased_again.job_id,
        "worker:atomic",
        leased_again.lease_epoch,
        PostTurnGovernanceErrorClassV2::SchemaViolation,
        PostTurnGovernanceFailureStage::ExecutionContract,
        PostTurnGovernanceFailureCode::InputContractRejected,
        "schema_violation",
        next_at + 1,
    )
    .expect("terminal safe diagnostic");
    assert_eq!(dead.status, PostTurnGovernanceJobStatusV2::DeadLetter);
    assert_eq!(
        dead.last_failure_code,
        Some(PostTurnGovernanceFailureCode::InputContractRejected)
    );
    assert_eq!(
        read_job(&platform, &dead.job_id).expect("read dead letter"),
        Some(dead)
    );
}

#[test]
fn typed_soul_completion_commits_and_replays_one_governance_transaction() {
    let platform = StorePlatform::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).expect("store config"),
    )
    .expect("store");
    let now_secs = now_secs();
    let budget = platform.current_runtime_budget(now_secs);
    let pending = pending_job(&platform, now_secs);
    ensure_governance_intent(&platform, scope(), &budget, &pending, now_secs)
        .expect("ensure intent");
    let leased = claim_governance_job(
        &platform,
        scope(),
        &budget,
        &pending.job_id,
        "worker:atomic-soul",
        now_secs + 60,
        authority(&platform, &budget, now_secs),
        now_secs,
    )
    .expect("claim");
    let soul_plan = unseeded_plan_for_scope(
        &platform,
        "governance-soul-operation",
        "space:atomic",
        "subject:atomic",
        "soul:atomic",
        now_secs + 1,
        scope(),
    );
    let replay_plan = soul_plan.clone();
    let additional_event = crate::MemoryStoreEvent::new(
        "governance-additional-memory:atomic-soul",
        MemoryStoreEventKind::MemoryWrite,
        scope(),
        now_secs + 1,
    )
    .with_plane("post_turn_memory")
    .with_record_key("additional-memory");
    let committed = complete_governance_job_with_subject_soul_plan(
        &platform,
        scope(),
        &budget,
        &leased.job_id,
        "worker:atomic-soul",
        leased.lease_epoch,
        decision_summary(),
        soul_plan,
        vec![StoreMutation::AppendEvent {
            event: Box::new(additional_event.clone()),
        }],
        Vec::new(),
        Vec::new(),
        now_secs + 1,
    )
    .expect("atomic typed Soul governance completion");
    assert_eq!(
        committed.job.status,
        PostTurnGovernanceJobStatusV2::Succeeded
    );
    assert!(matches!(
        committed.soul,
        SubjectSoulStoreMutationOutcome::Committed { .. }
    ));
    let read = platform
        .read_verified_subject_soul(
            "space:atomic",
            "soul:atomic",
            &SubjectSoulReadRequestV1 {
                target_subject_id: "subject:atomic".to_string(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            },
            &budget,
        )
        .expect("read atomic explicit unseeded Soul");
    assert!(matches!(
        read.outcome,
        SubjectSoulReadOutcomeV1::Verified { .. }
    ));
    let before_replay = platform
        .export_store_snapshot()
        .expect("snapshot before response-loss replay");
    let replayed = complete_governance_job_with_subject_soul_plan(
        &platform,
        scope(),
        &budget,
        &leased.job_id,
        "worker:atomic-soul",
        leased.lease_epoch,
        decision_summary(),
        replay_plan,
        vec![StoreMutation::AppendEvent {
            event: Box::new(additional_event),
        }],
        Vec::new(),
        Vec::new(),
        now_secs + 1,
    )
    .expect("response-loss replay");
    assert!(matches!(
        replayed.soul,
        SubjectSoulStoreMutationOutcome::Replayed { .. }
    ));
    assert_eq!(replayed.job, committed.job);
    assert_eq!(
        platform
            .export_store_snapshot()
            .expect("snapshot after response-loss replay"),
        before_replay,
        "replay must not duplicate Soul roots, revisions, receipts, audits, events, or job completion"
    );
}

#[test]
fn typed_soul_completion_budget_failure_changes_nothing() {
    let mut capacity = StoreCapacityBudget::full();
    capacity.event_log_max_items = 64;
    let excess_event_count = capacity.event_log_max_items + 1;
    let config = StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk)
        .expect("store config")
        .try_with_nonproduction_store_budget_limit(capacity.into_runtime_budget())
        .expect("constrained Store budget");
    let platform = StorePlatform::open(config).expect("store");
    let now_secs = now_secs();
    let budget = platform.current_runtime_budget(now_secs);
    let pending = pending_job(&platform, now_secs);
    ensure_governance_intent(&platform, scope(), &budget, &pending, now_secs)
        .expect("ensure intent");
    let leased = claim_governance_job(
        &platform,
        scope(),
        &budget,
        &pending.job_id,
        "worker:atomic-soul-budget",
        now_secs + 60,
        authority(&platform, &budget, now_secs),
        now_secs,
    )
    .expect("claim");
    let soul_plan = unseeded_plan_for_scope(
        &platform,
        "governance-soul-budget-operation",
        "space:atomic",
        "subject:atomic",
        "soul:atomic",
        now_secs + 1,
        scope(),
    );
    let before = platform
        .export_store_snapshot()
        .expect("snapshot before composite budget rejection");
    let over_budget_events = (0..excess_event_count)
        .map(|index| StoreMutation::AppendEvent {
            event: Box::new(
                crate::MemoryStoreEvent::new(
                    format!("over-budget-governance-event:{index}"),
                    MemoryStoreEventKind::MemoryWrite,
                    scope(),
                    now_secs + 1,
                )
                .with_plane("post_turn_memory")
                .with_record_key("over-budget-synthetic-plan"),
            ),
        })
        .collect();
    let error = complete_governance_job_with_subject_soul_plan(
        &platform,
        scope(),
        &budget,
        &leased.job_id,
        "worker:atomic-soul-budget",
        leased.lease_epoch,
        decision_summary(),
        soul_plan,
        over_budget_events,
        Vec::new(),
        Vec::new(),
        now_secs + 1,
    )
    .expect_err("composite must exceed constrained event capacity");
    assert_eq!(error.stage(), "subject_soul_store_capacity");
    assert_eq!(
        platform
            .export_store_snapshot()
            .expect("snapshot after composite budget rejection"),
        before,
        "failed composite must leave Soul roots/result/MOR/audit/events and governance job/index unchanged"
    );
}

#[test]
fn typed_soul_completion_rejects_additional_protected_writes_without_changes() {
    let platform = StorePlatform::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).expect("store config"),
    )
    .expect("store");
    let now_secs = now_secs();
    let budget = platform.current_runtime_budget(now_secs);
    let pending = pending_job(&platform, now_secs);
    ensure_governance_intent(&platform, scope(), &budget, &pending, now_secs)
        .expect("ensure intent");
    let leased = claim_governance_job(
        &platform,
        scope(),
        &budget,
        &pending.job_id,
        "worker:atomic-soul-protected",
        now_secs + 60,
        authority(&platform, &budget, now_secs),
        now_secs,
    )
    .expect("claim");
    let soul_plan = unseeded_plan_for_scope(
        &platform,
        "governance-soul-protected-operation",
        "space:atomic",
        "subject:atomic",
        "soul:atomic",
        now_secs + 1,
        scope(),
    );
    let before = platform
        .export_store_snapshot()
        .expect("snapshot before protected additional write rejection");
    let error = complete_governance_job_with_subject_soul_plan(
        &platform,
        scope(),
        &budget,
        &leased.job_id,
        "worker:atomic-soul-protected",
        leased.lease_epoch,
        decision_summary(),
        soul_plan,
        vec![StoreMutation::PutJson {
            namespace: "private_garden".to_string(),
            key: "forbidden-bypass".to_string(),
            value: serde_json::json!({"raw": "must-not-commit"}),
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "private_garden".to_string(),
            record_key: "forbidden-bypass".to_string(),
        }],
        Vec::new(),
        Vec::new(),
        now_secs + 1,
    )
    .expect_err("additional protected writes must not bypass typed Soul closure");
    assert_eq!(error.stage(), "post_turn_governance_subject_soul_complete");
    assert_eq!(
        platform
            .export_store_snapshot()
            .expect("snapshot after protected additional write rejection"),
        before,
        "rejected additional protected write must not mutate Soul, MOR, audit, events, or governance job/index"
    );
}

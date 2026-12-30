//! Unit, negative, SQLite WAL/`DeleteStrict`, and ported source-dependent tests
//! for `procedural_store` Stage S-2c-2b-1 (producer control, discovery, job lifecycle,
//! control cascades, and source dependents).

use std::collections::BTreeSet;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    canonical_turn_learning_digest, governed_evidence_document_content_digest,
    plan_governed_evidence_document_upsert, post_turn_governance_turn_header_digest,
    validate_governed_evidence_document, AdmittedAgentToolEvidenceV1, CanonicalTurnDelta,
    ConversationKey, ConversationScope, EvidenceDocumentScope, GovernedEvidenceDocument,
    GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentPlan,
    GovernedEvidenceDocumentSourceKind, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    GovernedOwnerRevisionRef, GovernedSourceLifecycleError, IngressKind, MemoryEvidenceAuthority,
    MemoryMutationBusinessResult, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryMutationReceipt, MemoryPrivacyClass,
    MemoryTurnDeliveryStatus, MemoryTurnProtocol, MemoryTurnSource,
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceIdentityV2, PostTurnGovernanceJob,
    PostTurnGovernancePrivacyAuthorityV1, PostTurnLearningEvidenceV3,
    ProceduralFeedbackAuthorityV2, ProceduralFeedbackErrorClassV1, ProceduralFeedbackIdentityV1,
    ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2, ProceduralFeedbackSourceV1,
    ProceduralLearningWorkV1, ProceduralMethodSourceDependentV1, ProceduralProducerBindingV1,
    ProceduralProducerClaimsV1, ProceduralProducerPrincipalV1, ProceduralProducerScopeV1,
    ProceduralProducerSourceAuthorityV1, ProceduralProducerSpecV1, ProceduralProducerStateV1,
    ProceduralReconciliationBlockV1, ProceduralReconciliationCheckpointV1,
    ProceduralReconciliationCursorV1, ProceduralReconciliationManifestPinV1,
    ProceduralReconciliationManifestPinsV1, ProceduralReconciliationPageAuthorityV1,
    ProceduralReconciliationTriggerV1, ProceduralReconciliationWorkV1,
    ProceduralSourceDependentsRootV1, ProceduralSourcePostImageV1, ProceduralSourceSensitivity,
    ProceduralSourceTransitionV1, ProceduralSubjectScopeV1, ProceduralSubjectValidityStateV1,
    ToolExecutionFactV1, ToolExecutionOutcome, ToolObservationDigest, TranscriptInputMessage,
    TranscriptLifecycleState, TranscriptTurnHeader, TranscriptTurnRecord,
    MAX_PROCEDURAL_SUBJECT_SCOPES, MEMORY_MUTATION_RECEIPT_NAMESPACE,
    POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
};
use bm_core::skills::{
    runtime_skill_scope_manifest_key, AgentToolRegistryRef, AgentToolRegistryScope,
    RuntimeSkillApplicability, RuntimeSkillCapabilityAffinity, RuntimeSkillCreationRef,
    RuntimeSkillEvidenceBinding, RuntimeSkillEvidenceKind, RuntimeSkillFailureMode,
    RuntimeSkillIntrinsicContract, RuntimeSkillLifecycle, RuntimeSkillOwnerBinding,
    RuntimeSkillOwnerRecord, RuntimeSkillOwningScope, RuntimeSkillProceduralContent,
    RuntimeSkillProjectionPolicy, RuntimeSkillScopeManifest, RuntimeSkillTrigger,
    RuntimeSkillTriggerKind, RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
};
use bm_core::Error;

use crate::learning::LearningQueueDiscovery;
use crate::runtime::governance_store::GovernanceIntentEnsureOutcome;
use crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
use crate::storage::backend::STORAGE_TX_STAGE;
use crate::storage::config::{StoreBackendConfig, StoreCapacityBudget};
use crate::storage::types::{IdempotencySpec, Mutation, Precondition, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;

use super::control_cascades::{
    plan_runtime_skill_control_in_snapshot, plan_transcript_control_in_snapshot,
};
use super::discovery::{
    discover_procedural_feedback_jobs, discover_subject_procedural_feedback_step,
};
use super::experience::verify_json_preconditions_in_snapshot;
use super::feedback_common::{
    read_job_in_snapshot, read_required_subject_root_in_snapshot, read_scope_index_in_snapshot,
    validate_subject_reconciliation_job,
};
use super::job_lifecycle::{
    claim_procedural_feedback_job, ensure_post_turn_learning_intents,
    reconcile_procedural_feedback_intents, retry_procedural_feedback_job,
    terminate_procedural_feedback_job, ProceduralIntentEnsureOutcome,
};
use super::producer::{control_procedural_producer, read_verified_producer_in_snapshot};
use super::source_dependents::{
    append_source_dependents_in_snapshot, bind_material_edges, source_dependent_addresses,
    validate_source_dependents_image_in_snapshot, verify_source_row_in_snapshot,
};
use super::{
    current_unix_secs, digest_serialized, encode, put_json,
    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    PROCEDURAL_FEEDBACK_JOB_NAMESPACE, PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
    PROCEDURAL_PRODUCER_HEAD_NAMESPACE, PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
    PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
    RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};

fn open_in_memory() -> MemoryStorage {
    let config = StoreBackendConfig::in_memory(crate::runtime::test_host_profile()).unwrap();
    MemoryStorage::open(config).unwrap()
}

#[cfg(feature = "sqlite-store")]
fn open_sqlite_with_mode(
    label: &str,
    mode: crate::storage::error::SqliteJournalMode,
) -> (MemoryStorage, std::path::PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "bm_proc_s2c2b1_{label}_{}_{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("proc.sqlite3");
    let cfg = StoreBackendConfig::sqlite(&db, crate::runtime::test_host_profile())
        .unwrap()
        .with_sqlite_journal_mode(mode);
    (MemoryStorage::open(cfg).unwrap(), dir)
}

fn budget_for(storage: &MemoryStorage, _now: u64) -> RuntimeBudgetReport {
    storage.runtime_budget(super::current_unix_secs())
}

fn scope_for(space: &str, subject: &str, channel: &str, chat: &str) -> StoreEventScope {
    StoreEventScope::new(subject, "owner", channel, chat)
        .with_memory_space(space)
        .with_subject(subject)
}

fn sample_producer_spec(
    space: &str,
    subject: &str,
    channel: &str,
    chat: &str,
    binding_id: &str,
) -> ProceduralProducerSpecV1 {
    let spec = ProceduralProducerSpecV1 {
        method_evaluators: Vec::new(),
        binding_id: binding_id.into(),
        scope: ProceduralProducerScopeV1 {
            memory_space_id: space.into(),
            mounted_subject_id: subject.into(),
            channel_id: channel.into(),
            chat_id: chat.into(),
        },
        principal: ProceduralProducerPrincipalV1::LocalCapability {
            capability_id: format!("executor-{binding_id}"),
        },
        source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
        claims: ProceduralProducerClaimsV1 {
            method_learning_materials: false,
            method_adoptions: false,
            method_task_evaluations: false,
            execution_facts: true,
            method_declarations: false,
            usage_feedback: true,
            source_classifications: vec![ProceduralSourceSensitivity::NonPrivate],
        },
        tools: vec![bm_core::memory::ProceduralProducerToolV1 {
            registry_ref: AgentToolRegistryRef {
                registry_id: "registry-a".into(),
                fingerprint: "fp-a".into(),
                scope: AgentToolRegistryScope::Global,
            },
            tool_id: "tool-a".into(),
            schema_fingerprint: "schema-v1".into(),
        }],
        source_config_ref: "synthetic-config".into(),
    };
    assert!(spec.claims.validate_contract());
    spec
}

fn producer_op(id: &str, space: &str, subject: &str) -> MemoryMutationOperationIdentity {
    MemoryMutationOperationIdentity::new(
        id,
        space,
        subject,
        "governor-a",
        MemoryMutationOperationKind::ProceduralProducerControl,
    )
    .unwrap()
}

pub(super) fn build_test_producer_intake_proof(
    storage: &MemoryStorage,
    space: &str,
    evidence: &PostTurnLearningEvidenceV3,
    now: u64,
) -> Option<super::selection::ProceduralIntakeProof> {
    let ProceduralFeedbackAuthorityV2::Producer {
        producer_revision, ..
    } = &evidence.authority
    else {
        return None;
    };
    let pstore = super::ProceduralStore::new(storage.clone());
    let budget = storage.runtime_budget(super::current_unix_secs());
    pstore
        .prepare_procedural_selection_authority(space, now, &budget)
        .unwrap();
    let store_incarnation = pstore.procedural_store_incarnation(space).unwrap();
    let current_head: bm_core::memory::ProceduralProducerHeadV1 = storage
        .with_snapshot(|snap| {
            let raw = snap
                .get_json(
                    crate::runtime::recall_store::PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
                    &producer_revision.binding_key,
                )?
                .expect("producer head must exist for test intake proof");
            super::decode(&raw, "test_intake_proof")
        })
        .unwrap();
    Some(super::selection::ProceduralIntakeProof {
        store_authority_digest: format!("sha256:{}", "6".repeat(64)),
        store_incarnation,
        current_head,
        evidence: evidence.clone(),
        source_preconditions: Vec::new(),
    })
}

#[allow(clippy::too_many_arguments)]
fn seed_settled_turn_header(
    storage: &MemoryStorage,
    space: &str,
    subject: &str,
    channel: &str,
    chat: &str,
    conversation_id: &str,
    turn_id: &str,
    turn_seq: u64,
    binding: &ProceduralProducerBindingV1,
    now: u64,
) -> (TranscriptTurnHeader, PostTurnLearningEvidenceV3) {
    let delta = CanonicalTurnDelta {
        turn_id: turn_id.into(),
        conversation: ConversationScope {
            channel: channel.into(),
            chat_id: chat.into(),
            conversation_id: Some(conversation_id.into()),
        },
        subject: subject.into(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: channel.into(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user("hello")],
        assistant_messages: vec![bm_core::memory::TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("world"),
        )],
        tool_observations: vec![ToolObservationDigest {
            observation_id: "obs-1".into(),
            call_id: "call-1".into(),
            tool_name: "tool-a".into(),
            summary: "ok".into(),
            external_content: false,
        }],
        external_content_used: false,
        candidate_ids: Vec::new(),
    };
    let canonical_turn_digest = canonical_turn_learning_digest(&delta).unwrap();
    let mut evidence = PostTurnLearningEvidenceV3 {
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: Some(format!("sha256:{}", "a".repeat(64))),
        schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        conversation_id: conversation_id.into(),
        turn_id: turn_id.into(),
        canonical_turn_digest,
        tool_call_count: 1,
        selection_receipt: None,
        runtime_skill_feedback: Vec::new(),
        agent_skill_feedback: Vec::new(),
        task_learning_feedback: Vec::new(),
        agent_tool_feedback: vec![AdmittedAgentToolEvidenceV1 {
            registry_ref: AgentToolRegistryRef {
                registry_id: "registry-a".into(),
                fingerprint: "fp-a".into(),
                scope: AgentToolRegistryScope::Global,
            },
            tool_id: "tool-a".into(),
            schema_fingerprint: "schema-v1".into(),
            execution_facts: vec![ToolExecutionFactV1 {
                observation_id: "obs-1".into(),
                call_id: "call-1".into(),
                outcome: ToolExecutionOutcome::Succeeded,
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                started_at: Some(now),
                completed_at: Some(now),
            }],
            method_evidence: Vec::new(),
            submitted_method_count: 0,
            rejected_methods: Vec::new(),
        }],
        authority: ProceduralFeedbackAuthorityV2::Producer {
            producer_revision: binding.revision_ref().unwrap(),
            source_authority: binding.spec.source_authority.clone(),
            confirmation: None,
        },
        learning_evidence_digest: String::new(),
    };
    evidence.learning_evidence_digest = evidence.canonical_digest().unwrap();
    assert!(evidence.validate_contract());

    let key = ConversationKey::new(space, channel, conversation_id).unwrap();
    let record = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &key,
        turn_seq,
        &delta,
        Vec::new(),
        Some(evidence.clone()),
        now,
    )
    .unwrap();
    let proof = build_test_producer_intake_proof(storage, space, &evidence, now);
    let tx_store = crate::runtime::transcript_store::TranscriptStore::new(storage.clone()).unwrap();
    tx_store
        .append_authorized_transcript_intake_atomic(
            &bm_core::memory::TranscriptAppendIntent {
                record,
                conversation_alias: None,
            },
            None,
            proof.as_ref(),
            Vec::new(),
            None,
        )
        .unwrap();
    let storage_key = TranscriptTurnHeader::storage_key_for(&key, subject, turn_id);
    let header: TranscriptTurnHeader = storage
        .with_snapshot(|snap| {
            let val = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &storage_key)?
                .expect("seeded turn header");
            super::decode(&val, "seed_turn")
        })
        .unwrap();
    header.validate_header().unwrap();
    assert!(header.permits_post_turn_learning());
    (header, evidence)
}

fn build_jobs_for_turn(
    header: &TranscriptTurnHeader,
    evidence: &PostTurnLearningEvidenceV3,
    chat: &str,
    now: u64,
) -> (PostTurnGovernanceJob, ProceduralFeedbackJobV2) {
    let transcript_digest = post_turn_governance_turn_header_digest(header).unwrap();
    let semantic = PostTurnGovernanceJob::pending(
        PostTurnGovernanceIdentityV2::new(
            &header.key.memory_space_id,
            &header.mounted_subject_id,
            &header.key.channel_id,
            chat,
            &header.key.conversation_id,
            &header.turn_id,
        )
        .unwrap(),
        header.turn_seq,
        transcript_digest.clone(),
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
    let procedural = ProceduralFeedbackJobV2::pending_work(
        ProceduralLearningWorkV1::Feedback {
            source: ProceduralFeedbackSourceV1 {
                identity: ProceduralFeedbackIdentityV1::new(
                    &header.key.memory_space_id,
                    &header.mounted_subject_id,
                    &header.key.channel_id,
                    chat,
                    &header.key.conversation_id,
                    &header.turn_id,
                )
                .unwrap(),
                transcript_sequence: header.turn_seq,
                transcript_digest,
                learning_evidence_digest: evidence.learning_evidence_digest.clone(),
                submitted_count: 1,
            },
        },
        3,
        now,
    )
    .unwrap();
    (semantic, procedural)
}

fn sample_derived_runtime_skill(
    space: &str,
    subject: &str,
    title: &str,
    revision: u64,
) -> RuntimeSkillOwnerRecord {
    let scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: subject.into(),
    };
    let digest = format!("sha256:{}", "7".repeat(64));
    let mut lifecycle = RuntimeSkillLifecycle::created(100).unwrap();
    if revision > 1 {
        lifecycle.updated_at = 100 + revision;
    }
    RuntimeSkillOwnerRecord::build(
        space,
        scope,
        RuntimeSkillCreationRef::AgentToolExperiencePromotion {
            experience_owner_ref: GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::AgentToolExperience,
                format!("exp-{title}"),
            ),
        },
        revision,
        RuntimeSkillIntrinsicContract {
            schema_version: RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
            applicability: RuntimeSkillApplicability::Global,
            triggers: vec![RuntimeSkillTrigger {
                kind: RuntimeSkillTriggerKind::QueryIntent,
                canonical_ref: format!("skill-{title}"),
            }],
            constraints: Vec::new(),
            premises: Vec::new(),
            failure_modes: vec![RuntimeSkillFailureMode::ExecutionFailed],
            evidence_bindings: vec![RuntimeSkillEvidenceBinding {
                kind: RuntimeSkillEvidenceKind::GovernedEvidence,
                safe_ref: format!("skill-{title}"),
                source_digest: digest,
            }],
            projection_policy: RuntimeSkillProjectionPolicy {
                privacy_class: MemoryPrivacyClass::SharedWithSubject,
                model_projection_allowed: true,
                require_all_mandatory_premises: true,
            },
            capability_affinities: vec![RuntimeSkillCapabilityAffinity::ProceduralRecall],
        },
        RuntimeSkillProceduralContent {
            title: title.into(),
            topic: "ops".into(),
            summary: format!("summary for {title} rev {revision}"),
            procedure: "step 1".into(),
        },
        lifecycle,
        MemoryPrivacyClass::SharedWithSubject,
    )
    .unwrap()
}

fn sample_evidence_document(
    space: &str,
    subject: &str,
    doc_id: &str,
    text: &str,
    now: u64,
) -> GovernedEvidenceDocument {
    let source_locator = format!("file:///policy/{doc_id}.md");
    let canonical_evidence_group =
        bm_core::memory::canonical_recall_evidence_group(&format!("group:{doc_id}"));
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        document_id: doc_id.into(),
        scope: EvidenceDocumentScope::SpaceShared,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::File,
        source_locator: source_locator.clone(),
        canonical_evidence_group: canonical_evidence_group.clone(),
        evidence_family_group: None,
        source_revision: 1,
        body: text.into(),
        chunks: Vec::new(),
        content_digest: governed_evidence_document_content_digest(
            &source_locator,
            &canonical_evidence_group,
            None,
            text,
            &[],
        ),
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::PublicRuntime,
        observed_at: now,
    };
    let GovernedEvidenceDocumentPlan::Created(doc) =
        plan_governed_evidence_document_upsert(None, &draft, now, 1)
    else {
        panic!("expected Created governed evidence document");
    };
    validate_governed_evidence_document(&doc).unwrap();
    doc
}

#[test]
fn producer_control_create_replay_update_and_revoke_advance_reconcile_epoch() {
    #[cfg_attr(not(feature = "sqlite-store"), allow(unused_mut))]
    let mut backends: Vec<(MemoryStorage, Option<std::path::PathBuf>)> =
        vec![(open_in_memory(), None)];
    #[cfg(feature = "sqlite-store")]
    {
        let (wal, wal_dir) = open_sqlite_with_mode(
            "producer_wal",
            crate::storage::error::SqliteJournalMode::Wal,
        );
        backends.push((wal, Some(wal_dir)));
        let (strict, strict_dir) = open_sqlite_with_mode(
            "producer_strict",
            crate::storage::error::SqliteJournalMode::DeleteStrict,
        );
        backends.push((strict, Some(strict_dir)));
    }

    for (storage, cleanup_dir) in backends {
        let now = current_unix_secs();
        let budget = budget_for(&storage, now);
        let scope = scope_for("space-a", "agent-a", "sdk.direct", "chat-a");
        let spec = sample_producer_spec("space-a", "agent-a", "sdk.direct", "chat-a", "p-1");

        // 1. Create initial producer: writes init proof + validity root (epoch 0) + head + binding + single receipt.
        let (binding, receipt, queued) = control_procedural_producer(
            &storage,
            &scope,
            &budget,
            producer_op("op-create", "space-a", "agent-a"),
            spec.clone(),
            ProceduralProducerStateV1::Active,
            None,
            now,
            &[],
        )
        .unwrap();
        assert!(!queued);
        assert_eq!(binding.revision, 1);
        assert_eq!(receipt.identity, binding.operation_identity);
        storage
            .with_snapshot(|snap| {
                let verified =
                    read_verified_producer_in_snapshot(snap, &binding.revision_ref().unwrap())?;
                assert_eq!(verified.current, binding);
                let subject = ProceduralSubjectScopeV1 {
                    memory_space_id: "space-a".into(),
                    mounted_subject_id: "agent-a".into(),
                };
                let root = read_required_subject_root_in_snapshot(
                    snap,
                    &subject.root_key().unwrap(),
                    "test",
                )?;
                assert_eq!(root.validity_epoch, 1);
                let init_key =
                    bm_core::memory::ProceduralSubjectInitializationV1::key(&subject).unwrap();
                assert!(snap
                    .get_json(PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE, &init_key)?
                    .is_some());
                Ok(())
            })
            .unwrap();

        // 2. Idempotent replay returns exact same binding/receipt with queued == false.
        let (replayed_binding, replayed_receipt, replayed_queued) = control_procedural_producer(
            &storage,
            &scope,
            &budget,
            producer_op("op-create", "space-a", "agent-a"),
            spec.clone(),
            ProceduralProducerStateV1::Active,
            None,
            now + 5,
            &[],
        )
        .unwrap();
        assert_eq!(replayed_binding, binding);
        assert_eq!(replayed_receipt, receipt);
        assert!(!replayed_queued);

        // 3. Same operation_id with divergent state MUST fail with Conflict (idempotency conflict).
        let mismatch = control_procedural_producer(
            &storage,
            &scope,
            &budget,
            producer_op("op-create", "space-a", "agent-a"),
            spec.clone(),
            ProceduralProducerStateV1::Revoked,
            None,
            now + 6,
            &[],
        );
        assert!(
            matches!(mismatch, Err(Error::Conflict { ref message, .. }) if message.contains("idempotency conflict")),
            "expected idempotency conflict, got: {mismatch:?}"
        );

        // 4. Stale expected revision returns Conflict.
        let stale = control_procedural_producer(
            &storage,
            &scope,
            &budget,
            producer_op("op-stale", "space-a", "agent-a"),
            spec.clone(),
            ProceduralProducerStateV1::Active,
            None,
            now + 7,
            &[],
        );
        assert!(
            matches!(stale, Err(Error::Conflict { ref message, .. }) if message.contains("expected revision is not current")),
            "expected stale revision conflict, got: {stale:?}"
        );

        // 5. Updating existing producer triggers ProducerControl reconciliation (epoch 0 -> 1).
        let mut updated_spec = spec.clone();
        updated_spec.source_config_ref = "synthetic-config-v2".into();
        let (binding_v2, _, queued_v2) = control_procedural_producer(
            &storage,
            &scope,
            &budget,
            producer_op("op-update", "space-a", "agent-a"),
            updated_spec.clone(),
            ProceduralProducerStateV1::Active,
            Some(binding.revision_ref().unwrap()),
            now + 10,
            &[],
        )
        .unwrap();
        assert!(queued_v2);
        assert_eq!(binding_v2.revision, 2);

        let first_reconcile_job_id = storage
            .with_snapshot(|snap| {
                let subject = ProceduralSubjectScopeV1 {
                    memory_space_id: "space-a".into(),
                    mounted_subject_id: "agent-a".into(),
                };
                let root = read_required_subject_root_in_snapshot(
                    snap,
                    &subject.root_key().unwrap(),
                    "test",
                )?;
                assert_eq!(root.validity_epoch, 2);
                let work = root.retained_work.last().unwrap().clone();
                let job = read_job_in_snapshot(snap, &work.job_id)?.unwrap();
                validate_subject_reconciliation_job(&root, &job)?;
                assert_eq!(job.status, ProceduralFeedbackJobStatusV1::Pending);
                Ok(work.job_id)
            })
            .unwrap();

        // 6. Revoking existing producer advances epoch 1 -> 2 and atomically cancels previous reconcile job.
        let (binding_v3, _, queued_v3) = control_procedural_producer(
            &storage,
            &scope,
            &budget,
            producer_op("op-revoke", "space-a", "agent-a"),
            updated_spec,
            ProceduralProducerStateV1::Revoked,
            Some(binding_v2.revision_ref().unwrap()),
            now + 20,
            &[],
        )
        .unwrap();
        assert!(queued_v3);
        assert_eq!(binding_v3.state, ProceduralProducerStateV1::Revoked);

        storage
            .with_snapshot(|snap| {
                let old_job = read_job_in_snapshot(snap, &first_reconcile_job_id)?.unwrap();
                assert_eq!(old_job.status, ProceduralFeedbackJobStatusV1::Cancelled);
                let subject = ProceduralSubjectScopeV1 {
                    memory_space_id: "space-a".into(),
                    mounted_subject_id: "agent-a".into(),
                };
                let root = read_required_subject_root_in_snapshot(
                    snap,
                    &subject.root_key().unwrap(),
                    "test",
                )?;
                assert_eq!(root.validity_epoch, 3);
                Ok(())
            })
            .unwrap();

        if let Some(dir) = cleanup_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[test]
fn discovery_single_snapshot_exact_and_paginated_scope_and_reconcile_tail() {
    let storage = open_in_memory();
    let now = current_unix_secs();
    let budget = budget_for(&storage, now);
    let subject = ProceduralSubjectScopeV1 {
        memory_space_id: "space-d".into(),
        mounted_subject_id: "agent-d".into(),
    };

    let scope_a = scope_for("space-d", "agent-d", "sdk.direct", "chat-a");
    let spec_a = sample_producer_spec("space-d", "agent-d", "sdk.direct", "chat-a", "prod-a");
    let (binding_a, _, _) = control_procedural_producer(
        &storage,
        &scope_a,
        &budget,
        producer_op("op-a1", "space-d", "agent-d"),
        spec_a.clone(),
        ProceduralProducerStateV1::Active,
        None,
        now,
        &[],
    )
    .unwrap();

    let scope_b = scope_for("space-d", "agent-d", "sdk.direct", "chat-b");
    let spec_b = sample_producer_spec("space-d", "agent-d", "sdk.direct", "chat-b", "prod-b");
    let (binding_b, _, _) = control_procedural_producer(
        &storage,
        &scope_b,
        &budget,
        producer_op("op-b1", "space-d", "agent-d"),
        spec_b.clone(),
        ProceduralProducerStateV1::Active,
        None,
        now + 1,
        &[],
    )
    .unwrap();

    let (header_a, ev_a) = seed_settled_turn_header(
        &storage,
        "space-d",
        "agent-d",
        "sdk.direct",
        "chat-a",
        "conv-a",
        "turn-a",
        1,
        &binding_a,
        now,
    );
    let (sem_a, proc_a) = build_jobs_for_turn(&header_a, &ev_a, "chat-a", now);
    ensure_post_turn_learning_intents(&storage, &scope_a, &budget, &sem_a, Some(&proc_a), now, &[])
        .unwrap();

    let (header_b, ev_b) = seed_settled_turn_header(
        &storage,
        "space-d",
        "agent-d",
        "sdk.direct",
        "chat-b",
        "conv-b",
        "turn-b",
        1,
        &binding_b,
        now + 100,
    );
    let (sem_b, mut proc_b) = build_jobs_for_turn(&header_b, &ev_b, "chat-b", now + 100);
    proc_b.next_attempt_at = Some(now + 200);
    let budget_100 = budget_for(&storage, now + 100);
    ensure_post_turn_learning_intents(
        &storage,
        &scope_b,
        &budget_100,
        &sem_b,
        Some(&proc_b),
        now + 100,
        &[],
    )
    .unwrap();

    let (_, _, queued) = control_procedural_producer(
        &storage,
        &scope_a,
        &budget,
        producer_op("op-a2", "space-d", "agent-d"),
        spec_a,
        ProceduralProducerStateV1::Revoked,
        Some(binding_a.revision_ref().unwrap()),
        now + 10,
        &[],
    )
    .unwrap();
    assert!(queued);

    let exact_b =
        discover_procedural_feedback_jobs(&storage, Some(&spec_b.scope), &subject, now + 15)
            .unwrap();
    assert!(matches!(
        exact_b.due.as_deref().map(|j| &j.work),
        Some(ProceduralLearningWorkV1::Reconcile { .. })
    ));
    assert_eq!(exact_b.next_due_at, Some(now + 200));

    let mut cursor = String::new();
    let mut page1 = LearningQueueDiscovery::default();
    let has_more_1 = discover_subject_procedural_feedback_step(
        &storage,
        &subject,
        &mut cursor,
        1,
        now + 15,
        &mut page1,
    )
    .unwrap();
    assert!(has_more_1);
    assert!(!cursor.is_empty());

    let mut page2 = LearningQueueDiscovery::default();
    let has_more_2 = discover_subject_procedural_feedback_step(
        &storage,
        &subject,
        &mut cursor,
        1,
        now + 15,
        &mut page2,
    )
    .unwrap();
    assert!(!has_more_2);
    assert!(page1.due.is_some() || page2.due.is_some());
    assert!(page2.due.is_some());
}

#[test]
fn ensure_post_turn_learning_intents_and_reconcile_intents_lifecycle() {
    let storage = open_in_memory();
    let now = current_unix_secs();
    let budget = budget_for(&storage, now);
    let scope = scope_for("space-l", "agent-l", "sdk.direct", "chat-l");
    let spec = sample_producer_spec("space-l", "agent-l", "sdk.direct", "chat-l", "prod-l");
    let (binding, _, _) = control_procedural_producer(
        &storage,
        &scope,
        &budget,
        producer_op("op-l1", "space-l", "agent-l"),
        spec.clone(),
        ProceduralProducerStateV1::Active,
        None,
        now,
        &[],
    )
    .unwrap();

    let (header, evidence) = seed_settled_turn_header(
        &storage,
        "space-l",
        "agent-l",
        "sdk.direct",
        "chat-l",
        "conv-l",
        "turn-l1",
        1,
        &binding,
        now,
    );
    let (sem, proc_job) = build_jobs_for_turn(&header, &evidence, "chat-l", now);

    let (sem_out, proc_out) = ensure_post_turn_learning_intents(
        &storage,
        &scope,
        &budget,
        &sem,
        Some(&proc_job),
        now,
        &[],
    )
    .unwrap();
    assert_eq!(sem_out, GovernanceIntentEnsureOutcome::Created);
    assert_eq!(proc_out, Some(ProceduralIntentEnsureOutcome::Created));

    let (sem_out2, proc_out2) = ensure_post_turn_learning_intents(
        &storage,
        &scope,
        &budget,
        &sem,
        Some(&proc_job),
        now + 1,
        &[],
    )
    .unwrap();
    assert_eq!(sem_out2, GovernanceIntentEnsureOutcome::AlreadyPresent);
    assert_eq!(
        proc_out2,
        Some(ProceduralIntentEnsureOutcome::AlreadyPresent)
    );

    let (header2, evidence2) = seed_settled_turn_header(
        &storage,
        "space-l",
        "agent-l",
        "sdk.direct",
        "chat-l",
        "conv-l",
        "turn-l2",
        2,
        &binding,
        now + 2,
    );
    let (_, proc_job2) = build_jobs_for_turn(&header2, &evidence2, "chat-l", now + 2);
    let identity = proc_job2.feedback_source().unwrap().identity.clone();
    let created = reconcile_procedural_feedback_intents(
        &storage,
        &scope,
        &budget,
        &identity,
        std::slice::from_ref(&proc_job2),
        2,
        "turn-l2",
        now + 3,
    )
    .unwrap();
    assert_eq!(created, 1);

    let non_monotonic = reconcile_procedural_feedback_intents(
        &storage,
        &scope,
        &budget,
        &identity,
        &[],
        2,
        "turn-l2",
        now + 4,
    );
    assert!(
        matches!(non_monotonic, Err(Error::Conflict { ref message, .. }) if message.contains("monotonically")),
        "expected monotonic cursor conflict, got: {non_monotonic:?}"
    );

    let claimed = claim_procedural_feedback_job(
        &storage,
        &scope,
        &budget,
        &proc_job.job_id,
        "worker-1",
        now + 60,
        now + 5,
    )
    .unwrap();
    assert_eq!(claimed.status, ProceduralFeedbackJobStatusV1::Leased);
    assert_eq!(claimed.lease_epoch, 1);

    let retried = retry_procedural_feedback_job(
        &storage,
        &scope,
        &budget,
        &proc_job.job_id,
        "worker-1",
        claimed.lease_epoch,
        ProceduralFeedbackErrorClassV1::StoreUnavailable,
        now + 6,
    )
    .unwrap();
    assert_eq!(retried.status, ProceduralFeedbackJobStatusV1::RetryWaiting);

    let claimed2_at = retried.next_attempt_at.unwrap() + 1;
    let budget_c2 = budget_for(&storage, claimed2_at);
    let claimed2 = claim_procedural_feedback_job(
        &storage,
        &scope,
        &budget_c2,
        &proc_job.job_id,
        "worker-2",
        claimed2_at + 100,
        claimed2_at,
    )
    .unwrap();
    let term_at = claimed2_at + 1;
    let budget_t = budget_for(&storage, term_at);
    let terminated = terminate_procedural_feedback_job(
        &storage,
        &scope,
        &budget_t,
        &proc_job.job_id,
        "worker-2",
        claimed2.lease_epoch,
        ProceduralFeedbackErrorClassV1::ClosureRejected,
        term_at,
    )
    .unwrap();
    assert_eq!(
        terminated.status,
        ProceduralFeedbackJobStatusV1::RepairRequired
    );
    storage
        .with_snapshot(|snap| {
            let idx = read_scope_index_in_snapshot(snap, &proc_job.discovery_root_key)?.unwrap();
            assert!(!idx.active_jobs.iter().any(|r| r.job_id == proc_job.job_id));
            assert!(idx
                .recent_terminal_jobs
                .iter()
                .any(|r| r.job_id == proc_job.job_id));
            Ok(())
        })
        .unwrap();

    // Terminating a Reconcile job with BudgetExceeded atomically blocks subject validity root as Capacity.
    let rec_ts = now + 300;
    let budget_rec = budget_for(&storage, rec_ts);
    let (binding_v2, _, queued) = control_procedural_producer(
        &storage,
        &scope,
        &budget_rec,
        producer_op("op-l2", "space-l", "agent-l"),
        spec,
        ProceduralProducerStateV1::Revoked,
        Some(binding.revision_ref().unwrap()),
        rec_ts,
        &[],
    )
    .unwrap();
    assert!(queued);
    assert_eq!(binding_v2.revision, 2);

    let subject = ProceduralSubjectScopeV1 {
        memory_space_id: "space-l".into(),
        mounted_subject_id: "agent-l".into(),
    };
    let rec_job_id = storage
        .with_snapshot(|snap| {
            let root =
                read_required_subject_root_in_snapshot(snap, &subject.root_key().unwrap(), "test")?;
            Ok(root.retained_work.last().unwrap().job_id.clone())
        })
        .unwrap();
    let rec_claim_ts = rec_ts + 5;
    let budget_rc = budget_for(&storage, rec_claim_ts);
    let rec_claimed = claim_procedural_feedback_job(
        &storage,
        &scope,
        &budget_rc,
        &rec_job_id,
        "reconciler-1",
        rec_claim_ts + 100,
        rec_claim_ts,
    )
    .unwrap();
    let rec_term_ts = rec_ts + 6;
    let budget_rt = budget_for(&storage, rec_term_ts);
    let rec_blocked = terminate_procedural_feedback_job(
        &storage,
        &scope,
        &budget_rt,
        &rec_job_id,
        "reconciler-1",
        rec_claimed.lease_epoch,
        ProceduralFeedbackErrorClassV1::BudgetExceeded,
        rec_term_ts,
    )
    .unwrap();
    assert_eq!(
        rec_blocked.status,
        ProceduralFeedbackJobStatusV1::RepairRequired
    );
    storage
        .with_snapshot(|snap| {
            let root =
                read_required_subject_root_in_snapshot(snap, &subject.root_key().unwrap(), "test")?;
            assert!(matches!(
                root.state,
                ProceduralSubjectValidityStateV1::Blocked {
                    reason: ProceduralReconciliationBlockV1::Capacity,
                    ..
                }
            ));
            validate_subject_reconciliation_job(&root, &rec_blocked)?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn runtime_skill_control_and_transcript_control_cascades() {
    let storage = open_in_memory();
    let now = current_unix_secs();
    let budget = budget_for(&storage, now);
    let scope = scope_for("space-c", "agent-c", "sdk.direct", "chat-c");
    let spec = sample_producer_spec("space-c", "agent-c", "sdk.direct", "chat-c", "prod-c");
    let (binding, _, _) = control_procedural_producer(
        &storage,
        &scope,
        &budget,
        producer_op("op-c1", "space-c", "agent-c"),
        spec,
        ProceduralProducerStateV1::Active,
        None,
        now,
        &[],
    )
    .unwrap();

    let skill_v1 = sample_derived_runtime_skill("space-c", "agent-c", "tool-a-helper", 1);
    let binding_v1 = RuntimeSkillOwnerBinding::from_record(&skill_v1).unwrap();
    let owning_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: "agent-c".into(),
    };
    let manifest_key = runtime_skill_scope_manifest_key("space-c", &owning_scope).unwrap();
    let manifest =
        RuntimeSkillScopeManifest::build(1, "space-c", owning_scope, vec![binding_v1.clone()], 64)
            .unwrap();
    let mut seed_batch = WriteBatch::new("seed_skill_v1");
    seed_batch.mutations.push(put_json(
        RUNTIME_SKILL_RECORD_NAMESPACE,
        &binding_v1.owner_physical_key,
        encode(&skill_v1, "test").unwrap(),
    ));
    seed_batch.mutations.push(put_json(
        RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        &manifest_key,
        encode(&manifest, "test").unwrap(),
    ));
    storage.commit(seed_batch).unwrap();

    // 1. Positive control: reconciliation-owned key skips cascade.
    let skill_v2 = skill_v1.retire(105).unwrap();
    let owned_keys: BTreeSet<String> = [binding_v1.owner_physical_key.clone()]
        .into_iter()
        .collect();
    let owned_batch_len = storage
        .with_snapshot(|snap| {
            let mut batch = WriteBatch::new("tx_owned_edit");
            batch.mutations.push(put_json(
                RUNTIME_SKILL_RECORD_NAMESPACE,
                &binding_v1.owner_physical_key,
                encode(&skill_v2, "test").unwrap(),
            ));
            plan_runtime_skill_control_in_snapshot(
                snap,
                &scope,
                &mut batch,
                None,
                &owned_keys,
                now + 5,
                StoreCapacityBudget::full(),
            )?;
            Ok(batch.mutations.len())
        })
        .unwrap();
    assert_eq!(owned_batch_len, 1);

    // 2. Uncontrolled edit on derived runtime skill appends RuntimeSkillControl reconciliation job.
    let batch = storage
        .with_snapshot(|snap| {
            let mut batch = WriteBatch::new("tx_manual_edit");
            batch.mutations.push(put_json(
                RUNTIME_SKILL_RECORD_NAMESPACE,
                &binding_v1.owner_physical_key,
                encode(&skill_v2, "test").unwrap(),
            ));
            plan_runtime_skill_control_in_snapshot(
                snap,
                &scope,
                &mut batch,
                None,
                &BTreeSet::new(),
                now + 10,
                StoreCapacityBudget::full(),
            )?;
            Ok(batch)
        })
        .unwrap();
    assert!(batch.mutations.len() > 1);
    storage.commit(batch).unwrap();

    let subject = ProceduralSubjectScopeV1 {
        memory_space_id: "space-c".into(),
        mounted_subject_id: "agent-c".into(),
    };
    storage
        .with_snapshot(|snap| {
            let root =
                read_required_subject_root_in_snapshot(snap, &subject.root_key().unwrap(), "test")?;
            assert_eq!(root.validity_epoch, 2);
            let job =
                read_job_in_snapshot(snap, &root.retained_work.last().unwrap().job_id)?.unwrap();
            assert!(matches!(
                job.work,
                ProceduralLearningWorkV1::Reconcile { ref source }
                    if matches!(source.trigger, ProceduralReconciliationTriggerV1::RuntimeSkillControl { .. })
            ));
            Ok(())
        })
        .unwrap();

    // 3. Transcript withdrawal (Delivered -> Masked): missing ProceduralLifecycle op fails, valid op triggers TranscriptLifecycle.
    let (header, _) = seed_settled_turn_header(
        &storage,
        "space-c",
        "agent-c",
        "sdk.direct",
        "chat-c",
        "conv-c",
        "turn-c1",
        1,
        &binding,
        now + 15,
    );
    let mut masked = header.clone();
    masked.lifecycle_state = TranscriptLifecycleState::Masked;
    masked.updated_at = now + 20;
    let turn_key = TranscriptTurnHeader::storage_key_for(&header.key, "agent-c", "turn-c1");

    let missing_op = storage.with_snapshot(|snap| {
        let mut batch = WriteBatch::new("tx_mask_no_op");
        batch.mutations.push(put_json(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &turn_key,
            encode(&masked, "test").unwrap(),
        ));
        plan_transcript_control_in_snapshot(
            snap,
            &scope,
            &mut batch,
            None,
            now + 20,
            StoreCapacityBudget::full(),
        )
    });
    assert!(
        matches!(missing_op, Err(Error::Config { ref stage, .. }) if *stage == "procedural_transcript_control"),
        "expected missing ProceduralLifecycle op rejection, got: {missing_op:?}"
    );

    let lifecycle_op = MemoryMutationOperationIdentity::new(
        "op-mask-1",
        "space-c",
        "agent-c",
        "governor-c",
        MemoryMutationOperationKind::ProceduralLifecycle,
    )
    .unwrap();
    let mask_batch = storage
        .with_snapshot(|snap| {
            let mut batch = WriteBatch::new("tx_mask_valid");
            batch.mutations.push(put_json(
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                &turn_key,
                encode(&masked, "test").unwrap(),
            ));
            plan_transcript_control_in_snapshot(
                snap,
                &scope,
                &mut batch,
                Some(&lifecycle_op),
                now + 20,
                StoreCapacityBudget::full(),
            )?;
            Ok(batch)
        })
        .unwrap();
    storage.commit(mask_batch).unwrap();

    storage
        .with_snapshot(|snap| {
            let root =
                read_required_subject_root_in_snapshot(snap, &subject.root_key().unwrap(), "test")?;
            assert_eq!(root.validity_epoch, 3);
            let job =
                read_job_in_snapshot(snap, &root.retained_work.last().unwrap().job_id)?.unwrap();
            assert!(matches!(
                job.work,
                ProceduralLearningWorkV1::Reconcile { ref source }
                    if matches!(source.trigger, ProceduralReconciliationTriggerV1::TranscriptLifecycle { .. })
            ));
            Ok(())
        })
        .unwrap();

    // F3: Same-batch SourceChange advance must fence new reconcile job_id as JsonAbsent
    // and reject when that job_id already exists in snapshot.
    let (header2, _) = seed_settled_turn_header(
        &storage,
        "space-c",
        "agent-c",
        "sdk.direct",
        "chat-c",
        "conv-c",
        "turn-c2",
        2,
        &binding,
        now + 25,
    );
    let mut masked2 = header2.clone();
    masked2.lifecycle_state = TranscriptLifecycleState::Masked;
    masked2.updated_at = now + 30;
    let turn_key2 = TranscriptTurnHeader::storage_key_for(&header2.key, "agent-c", "turn-c2");
    let lifecycle_op2 = MemoryMutationOperationIdentity::new(
        "op-mask-2",
        "space-c",
        "agent-c",
        "governor-c",
        MemoryMutationOperationKind::ProceduralLifecycle,
    )
    .unwrap();
    let (pre_root, sc_work, sc_job, sc_after_root) = storage
        .with_snapshot(|snap| {
            let root =
                read_required_subject_root_in_snapshot(snap, &subject.root_key().unwrap(), "test")?;
            let owner = GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                "doc-cascade",
            );
            let rev1 = GovernedOwnerRevisionRef::try_new(owner.clone(), 1).unwrap();
            let work = ProceduralReconciliationWorkV1 {
                scope: subject.clone(),
                target_epoch: root.validity_epoch + 1,
                trigger: ProceduralReconciliationTriggerV1::SourceChange {
                    transaction_id: "tx_sc_mask".into(),
                    operation: None,
                    changes: vec![ProceduralSourceTransitionV1 {
                        owner_ref: owner,
                        before: ProceduralSourcePostImageV1::Present {
                            revision: rev1,
                            content_digest: format!("sha256:{}", "d".repeat(64)),
                        },
                        after: ProceduralSourcePostImageV1::Deleted,
                    }],
                },
            };
            let job = ProceduralFeedbackJobV2::pending_work(
                ProceduralLearningWorkV1::Reconcile {
                    source: work.clone(),
                },
                5,
                now + 30,
            )?;
            let after_root = root.begin(&work, MAX_PROCEDURAL_SUBJECT_SCOPES)?;
            Ok((root, work, job, after_root))
        })
        .unwrap();
    let _ = (&pre_root, &sc_work);
    // Positive control: fresh job_id passes and records JsonAbsent CAS precondition on job_id.
    let sc_batch = storage
        .with_snapshot(|snap| {
            let mut batch = WriteBatch::new("tx_sc_mask");
            batch.mutations.push(put_json(
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                &turn_key2,
                encode(&masked2, "test").unwrap(),
            ));
            batch.mutations.push(put_json(
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                &subject.root_key().unwrap(),
                encode(&sc_after_root, "test").unwrap(),
            ));
            batch.mutations.push(put_json(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &sc_job.job_id,
                encode(&sc_job, "test").unwrap(),
            ));
            plan_transcript_control_in_snapshot(
                snap,
                &scope,
                &mut batch,
                Some(&lifecycle_op2),
                now + 30,
                StoreCapacityBudget::full(),
            )?;
            Ok(batch)
        })
        .unwrap();
    assert!(
        sc_batch.preconditions.contains(&Precondition::JsonAbsent {
            namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(),
            key: sc_job.job_id.clone(),
        }),
        "same-batch SourceChange advance must fence job_id as JsonAbsent"
    );

    // Negative control: if sc_job.job_id already exists in snapshot, plan_transcript_control_in_snapshot rejects.
    let mut seed_collision = WriteBatch::new("seed_preexisting_job");
    seed_collision.mutations.push(put_json(
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        &sc_job.job_id,
        encode(&sc_job, "test").unwrap(),
    ));
    storage.commit(seed_collision).unwrap();
    let collision_err = storage.with_snapshot(|snap| {
        let mut batch = WriteBatch::new("tx_sc_mask");
        batch.mutations.push(put_json(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &turn_key2,
            encode(&masked2, "test").unwrap(),
        ));
        batch.mutations.push(put_json(
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            &subject.root_key().unwrap(),
            encode(&sc_after_root, "test").unwrap(),
        ));
        batch.mutations.push(put_json(
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
            &sc_job.job_id,
            encode(&sc_job, "test").unwrap(),
        ));
        plan_transcript_control_in_snapshot(
            snap,
            &scope,
            &mut batch,
            Some(&lifecycle_op2),
            now + 30,
            StoreCapacityBudget::full(),
        )
    });
    assert!(
        matches!(collision_err, Err(Error::Config { ref stage, .. }) if *stage == "procedural_transcript_control"),
        "expected pre-existing reconcile job_id rejection, got: {collision_err:?}"
    );
}

#[test]
fn source_dependents_admission_and_method_edge_provenance() {
    // 1. Ported legacy test: malformed method material cannot bypass typed source dependency admission.
    let malformed = serde_json::json!({"body": {"kind": "method", "sources": []}});
    let malformed_err =
        source_dependent_addresses(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &malformed, false);
    assert!(
        matches!(malformed_err, Err(Error::Config { ref stage, .. }) if *stage == "procedural_source_closure_repair_required"),
        "expected typed source closure error, got: {malformed_err:?}"
    );

    // 2. Ported legacy test: bind_material_edges requires completed semantic job for new origins, permits copy reuse.
    let owner = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "source");
    let revision = GovernedOwnerRevisionRef::try_new(owner.clone(), 1).unwrap();
    let root = ProceduralSourceDependentsRootV1::create(
        "space".into(),
        owner,
        ProceduralSourcePostImageV1::Present {
            revision: revision.clone(),
            content_digest: format!("sha256:{}", "a".repeat(64)),
        },
        "create".into(),
        None,
    )
    .unwrap();
    let edge = ProceduralMethodSourceDependentV1 {
        scope: ProceduralSubjectScopeV1 {
            memory_space_id: "space".into(),
            mounted_subject_id: "agent".into(),
        },
        owner_revision: GovernedOwnerRevisionRef::try_new(
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::AgentToolExperience, "method"),
            1,
        )
        .unwrap(),
        content_digest: format!("sha256:{}", "b".repeat(64)),
        source_job_id: "semantic-job".into(),
        source_revision: revision,
    };
    let unproven = bind_material_edges(&root, std::slice::from_ref(&edge), &BTreeSet::new());
    assert!(
        matches!(unproven, Err(Error::Config { ref stage, .. }) if *stage == "procedural_source_closure_repair_required"),
        "expected unproven semantic job rejection, got: {unproven:?}"
    );
    let completed: BTreeSet<String> = [edge.source_job_id.clone()].into_iter().collect();
    let bound = bind_material_edges(&root, std::slice::from_ref(&edge), &completed).unwrap();
    assert_eq!(bound.method_dependents, vec![edge.clone()]);
    let mut copied = edge;
    copied.owner_revision.owner_revision = 2;
    copied.content_digest = format!("sha256:{}", "c".repeat(64));
    assert_eq!(
        bind_material_edges(&bound, &[copied], &BTreeSet::new()).unwrap(),
        bound
    );

    // 3. Direct caller mutation of PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE is rejected.
    let storage = open_in_memory();
    let now = current_unix_secs();
    let budget = budget_for(&storage, now);
    let scope_a = scope_for("space-s", "agent-a", "sdk.direct", "chat-a");
    let direct_err = storage.with_snapshot(|snap| {
        let mut batch = WriteBatch::new("forged_root");
        batch.mutations.push(put_json(
            PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
            "any-key",
            serde_json::json!({}),
        ));
        append_source_dependents_in_snapshot(
            snap,
            &scope_a,
            &mut batch,
            None,
            now,
            StoreCapacityBudget::full(),
        )
    });
    assert!(
        matches!(direct_err, Err(Error::InvalidInput { ref stage, .. }) if *stage == "procedural_source_root_authority"),
        "expected direct root write rejection, got: {direct_err:?}"
    );

    // 4. Create governed evidence doc + derive source root + bind cross-subject producer + delete doc -> cross-subject SourceChange fanout + DeletedIdentityCannotBeRecreated.
    let doc_v1 = sample_evidence_document("space-s", "agent-a", "doc-1", "policy v1", now);
    let doc_owner =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::EvidenceDocument, "doc-1");
    let doc_rev1 = GovernedOwnerRevisionRef::try_new(doc_owner.clone(), 1).unwrap();
    let create_doc_batch = storage
        .with_snapshot(|snap| {
            let mut batch = WriteBatch::new("tx_doc_create");
            batch.mutations.push(put_json(
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                &doc_v1.physical_key,
                encode(&doc_v1, "test").unwrap(),
            ));
            append_source_dependents_in_snapshot(
                snap,
                &scope_a,
                &mut batch,
                None,
                now,
                StoreCapacityBudget::full(),
            )?;
            Ok(batch)
        })
        .unwrap();
    storage.commit(create_doc_batch).unwrap();

    // Register a GovernedSource producer under subject agent-b in the same space-s!
    let scope_b = scope_for("space-s", "agent-b", "sdk.direct", "chat-b");
    let mut spec_b = sample_producer_spec("space-s", "agent-b", "sdk.direct", "chat-b", "prod-b");
    spec_b.source_authority = ProceduralProducerSourceAuthorityV1::GovernedSource {
        source_revision: doc_rev1,
    };
    spec_b.claims.execution_facts = false;
    spec_b.claims.usage_feedback = false;
    spec_b.claims.method_declarations = true;
    assert!(spec_b.validate_contract());
    let (binding_b, _, _) = control_procedural_producer(
        &storage,
        &scope_b,
        &budget,
        producer_op("op-bind-b", "space-s", "agent-b"),
        spec_b,
        ProceduralProducerStateV1::Active,
        None,
        now + 1,
        &[],
    )
    .unwrap();
    assert_eq!(binding_b.revision, 1);

    // Positive control: verify_source_row_in_snapshot passes for the derived root & its single-receipt producer proof.
    let root_key = ProceduralSourceDependentsRootV1::key("space-s", &doc_owner).unwrap();
    storage
        .with_snapshot(|snap| {
            let root_val = snap
                .get_json(PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE, &root_key)?
                .unwrap();
            verify_source_row_in_snapshot(
                snap,
                PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
                &root_key,
                &root_val,
                true,
            )
        })
        .unwrap();

    // Negative control: forged receipt transaction_id fails verify_source_row_in_snapshot.
    let forged_op = MemoryMutationOperationIdentity::new(
        "op-forged-src",
        "space-s",
        "agent-a",
        "governor-a",
        MemoryMutationOperationKind::ProceduralProducerControl,
    )
    .unwrap();
    let forged_tx = digest_serialized("forged_tx", &"tx-1", "test").unwrap();
    let forged_effect = digest_serialized("forged_eff", &"eff-1", "test").unwrap();
    let forged_intent = digest_serialized("forged_intent", &"int-1", "test").unwrap();
    let forged_receipt = MemoryMutationReceipt::new(
        forged_op.clone(),
        forged_intent,
        forged_effect,
        forged_tx,
        MemoryMutationEffect::Changed,
        1,
        now + 2,
    )
    .unwrap();
    forged_receipt.validate_contract().unwrap();
    let mut seed_forged = WriteBatch::new("seed_forged_receipt")
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    seed_forged.mutations.push(put_json(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &forged_op.storage_key(),
        encode(&forged_receipt, "test").unwrap(),
    ));
    storage.commit(seed_forged).unwrap();

    storage
        .with_snapshot(|snap| {
            let tampered_root = ProceduralSourceDependentsRootV1::create(
                "space-s".into(),
                doc_owner.clone(),
                ProceduralSourcePostImageV1::Present {
                    revision: GovernedOwnerRevisionRef::try_new(doc_owner.clone(), 1).unwrap(),
                    content_digest: format!("sha256:{}", doc_v1.content_digest),
                },
                "tx-different".into(),
                Some(forged_op.clone()),
            )
            .unwrap();
            tampered_root.validate().unwrap();
            let err = verify_source_row_in_snapshot(
                snap,
                PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
                &root_key,
                &encode(&tampered_root, "test").unwrap(),
                false,
            );
            assert!(
                matches!(err, Err(Error::Config { ref stage, .. }) if *stage == "procedural_source_closure_repair_required"),
                "expected forged receipt rejection, got: {err:?}"
            );
            Ok(())
        })
        .unwrap();

    // Delete doc-1 from agent-a's scope -> cross-subject SourceChange fanout invalidates agent-b!
    let delete_op = MemoryMutationOperationIdentity::new(
        "op-del-doc-1",
        "space-s",
        "agent-a",
        "governor-a",
        MemoryMutationOperationKind::Write,
    )
    .unwrap();
    let delete_tx = digest_serialized("del_doc_tx", &"tx_doc_delete", "test").unwrap();
    let delete_intent = digest_serialized("del_doc_intent", &"doc-1", "test").unwrap();
    let delete_effect = digest_serialized("del_doc_effect", &"doc-1", "test").unwrap();
    let delete_receipt = MemoryMutationReceipt::new(
        delete_op.clone(),
        delete_intent.clone(),
        delete_effect,
        delete_tx.clone(),
        MemoryMutationEffect::Changed,
        3,
        now + 10,
    )
    .unwrap();
    delete_receipt.validate_contract().unwrap();
    delete_receipt.business_result_digest().unwrap();
    let delete_idem = IdempotencySpec {
        receipt_storage_key: delete_op.storage_key(),
        intent_digest: delete_intent,
        receipt: delete_receipt,
        quota: None,
        max_receipts: None,
    };
    let delete_batch = storage
        .with_snapshot(|snap| {
            let mut batch = WriteBatch::new(delete_tx.clone());
            batch.mutations.push(Mutation::DeleteJson {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
                key: doc_v1.physical_key.clone(),
            });
            append_source_dependents_in_snapshot(
                snap,
                &scope_a,
                &mut batch,
                Some(&delete_op),
                now + 10,
                StoreCapacityBudget::full(),
            )?;
            // F2 positive control: pre-commit validation with WriteBatch::idempotency passes when pending receipt is overlaid.
            validate_source_dependents_image_in_snapshot(snap, &batch.mutations, Some(&delete_idem))?;
            // F2 negative control 0: without idempotency overlay, pending operation receipt is missing and fails.
            let missing_idem =
                validate_source_dependents_image_in_snapshot(snap, &batch.mutations, None);
            assert!(
                matches!(missing_idem, Err(Error::Config { ref stage, .. }) if *stage == "procedural_source_closure_repair_required"),
                "expected missing pending receipt rejection, got: {missing_idem:?}"
            );
            // F2 negative control 1: raw delete of DOCUMENT without updating ROOT fails.
            let omit_root = validate_source_dependents_image_in_snapshot(
                snap,
                &[Mutation::DeleteJson {
                    namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
                    key: doc_v1.physical_key.clone(),
                }],
                None,
            );
            assert!(
                matches!(omit_root, Err(Error::Config { ref stage, .. }) if *stage == "procedural_source_closure_repair_required"),
                "expected missing root update rejection, got: {omit_root:?}"
            );
            // F2 negative control 2: raw delete of ROOT itself fails.
            let delete_root = validate_source_dependents_image_in_snapshot(
                snap,
                &[Mutation::DeleteJson {
                    namespace: PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE.into(),
                    key: root_key.clone(),
                }],
                None,
            );
            assert!(
                matches!(delete_root, Err(Error::Config { ref stage, .. }) if *stage == "procedural_source_closure_repair_required"),
                "expected root deletion rejection, got: {delete_root:?}"
            );
            // F2 negative control 3: deleting a bound PRODUCER material while referenced by ROOT fails.
            let delete_producer = validate_source_dependents_image_in_snapshot(
                snap,
                &[Mutation::DeleteJson {
                    namespace: PROCEDURAL_PRODUCER_BINDING_NAMESPACE.into(),
                    key: binding_b.revision_ref().unwrap().material_key(),
                }],
                None,
            );
            assert!(
                matches!(delete_producer, Err(Error::Config { ref stage, .. }) if *stage == "procedural_source_closure_repair_required"),
                "expected bound producer deletion rejection, got: {delete_producer:?}"
            );
            // R2-F1 negative control 4: overwriting bound GovernedSource PRODUCER row with a valid
            // RuntimeObservation producer must still re-verify the overwritten pre-image ROOT and fail.
            let replacement_spec =
                sample_producer_spec("space-s", "agent-b", "sdk.direct", "chat-b", "prod-b");
            let replacement_binding = ProceduralProducerBindingV1::build(
                replacement_spec,
                ProceduralProducerStateV1::Active,
                producer_op("op-overwrite-b", "space-s", "agent-b"),
                now + 5,
                None,
            )
            .unwrap();
            assert!(replacement_binding.validate_contract());
            let overwrite_producer = validate_source_dependents_image_in_snapshot(
                snap,
                &[put_json(
                    PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
                    &binding_b.revision_ref().unwrap().material_key(),
                    encode(&replacement_binding, "test").unwrap(),
                )],
                None,
            );
            assert!(
                matches!(overwrite_producer, Err(Error::Config { ref stage, .. }) if *stage == "procedural_source_closure_repair_required"),
                "expected overwritten GovernedSource producer rejection, got: {overwrite_producer:?}"
            );
            // R2-F1 negative control 5: deleting bound PRODUCER HEAD while referenced by ROOT fails.
            let delete_head = validate_source_dependents_image_in_snapshot(
                snap,
                &[Mutation::DeleteJson {
                    namespace: PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
                    key: binding_b.spec.binding_key().unwrap(),
                }],
                None,
            );
            assert!(
                matches!(delete_head, Err(Error::Config { ref stage, .. }) if *stage == "procedural_source_closure_repair_required"),
                "expected bound producer head deletion rejection, got: {delete_head:?}"
            );
            batch.idempotency = Some(delete_idem.clone());
            Ok(batch)
        })
        .unwrap();
    storage.commit(delete_batch).unwrap();

    storage
        .with_snapshot(|snap| {
            let subject_b = ProceduralSubjectScopeV1 {
                memory_space_id: "space-s".into(),
                mounted_subject_id: "agent-b".into(),
            };
            let root_b = read_required_subject_root_in_snapshot(
                snap,
                &subject_b.root_key().unwrap(),
                "test",
            )?;
            assert_eq!(root_b.validity_epoch, 2);
            let job_id = root_b.retained_work.last().unwrap().job_id.clone();
            let job = read_job_in_snapshot(snap, &job_id)?.unwrap();
            assert!(matches!(
                job.work,
                ProceduralLearningWorkV1::Reconcile { ref source }
                    if matches!(source.trigger, ProceduralReconciliationTriggerV1::SourceChange { .. })
            ));
            Ok(())
        })
        .unwrap();

    // Recreating a Deleted governed source identity MUST fail with DeletedIdentityCannotBeRecreated.
    let doc_v2 = sample_evidence_document("space-s", "agent-a", "doc-1", "recreated", now + 20);
    let recreate_err = storage.with_snapshot(|snap| {
        let mut batch = WriteBatch::new("tx_doc_recreate");
        batch.mutations.push(put_json(
            GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
            &doc_v2.physical_key,
            encode(&doc_v2, "test").unwrap(),
        ));
        append_source_dependents_in_snapshot(
            snap,
            &scope_a,
            &mut batch,
            None,
            now + 20,
            StoreCapacityBudget::full(),
        )
    });
    assert!(
        matches!(
            recreate_err,
            Err(Error::Other { ref stage, ref source })
                if *stage == "governed_source_deleted_identity"
                    && source.downcast_ref::<GovernedSourceLifecycleError>()
                        == Some(&GovernedSourceLifecycleError::DeletedIdentityCannotBeRecreated)
        ),
        "expected DeletedIdentityCannotBeRecreated, got: {recreate_err:?}"
    );
}

#[test]
fn blob_precondition_digest_mismatch_matches_storage_backend_code() {
    let storage = open_in_memory();
    let payload = b"hello-blob".to_vec();
    let exact_sha = crate::storage::backend::sha256_bytes(&payload);
    let mut wrong_sha = exact_sha;
    wrong_sha[0] ^= 0xff;

    let mut seed = WriteBatch::new("seed_blob");
    seed.mutations.push(Mutation::PutBlob {
        namespace: crate::storage::schema::GENERIC_SKILL_BLOB_NAMESPACE.into(),
        key: "k1".into(),
        bytes: payload,
    });
    storage.commit(seed).unwrap();

    storage
        .with_snapshot(|snap| {
            // Positive control passes.
            verify_json_preconditions_in_snapshot(
                snap,
                &[Precondition::BlobExactSha256 {
                    namespace: crate::storage::schema::GENERIC_SKILL_BLOB_NAMESPACE.into(),
                    key: "k1".into(),
                    expected_sha256: exact_sha,
                }],
            )?;
            // Negative control returns exact storage backend code "precondition_blob_digest_mismatch".
            let err = verify_json_preconditions_in_snapshot(
                snap,
                &[Precondition::BlobExactSha256 {
                    namespace: crate::storage::schema::GENERIC_SKILL_BLOB_NAMESPACE.into(),
                    key: "k1".into(),
                    expected_sha256: wrong_sha,
                }],
            );
            assert!(
                matches!(err, Err(Error::Conflict { ref stage, ref message })
                    if *stage == STORAGE_TX_STAGE && message == "precondition_blob_digest_mismatch"),
                "expected exact precondition_blob_digest_mismatch, got: {err:?}"
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn persisted_reconciliation_checkpoint_proof_enforced_on_read_job() {
    let storage = open_in_memory();
    let now = current_unix_secs();
    let budget = budget_for(&storage, now);
    let scope = scope_for("space-cp", "agent-cp", "sdk.direct", "chat-cp");
    let spec = sample_producer_spec("space-cp", "agent-cp", "sdk.direct", "chat-cp", "prod-cp");
    let (binding, _, _) = control_procedural_producer(
        &storage,
        &scope,
        &budget,
        producer_op("op-cp1", "space-cp", "agent-cp"),
        spec.clone(),
        ProceduralProducerStateV1::Active,
        None,
        now,
        &[],
    )
    .unwrap();
    let (_, _, queued) = control_procedural_producer(
        &storage,
        &scope,
        &budget,
        producer_op("op-cp2", "space-cp", "agent-cp"),
        spec,
        ProceduralProducerStateV1::Revoked,
        Some(binding.revision_ref().unwrap()),
        now + 1,
        &[],
    )
    .unwrap();
    assert!(queued);

    let subject = ProceduralSubjectScopeV1 {
        memory_space_id: "space-cp".into(),
        mounted_subject_id: "agent-cp".into(),
    };
    let (root, rec_job_id) = storage
        .with_snapshot(|snap| {
            let root =
                read_required_subject_root_in_snapshot(snap, &subject.root_key().unwrap(), "test")?;
            let id = root.retained_work.last().unwrap().job_id.clone();
            Ok((root, id))
        })
        .unwrap();
    let claimed = claim_procedural_feedback_job(
        &storage,
        &scope,
        &budget,
        &rec_job_id,
        "reconciler-1",
        now + 120,
        now + 2,
    )
    .unwrap();
    let ProceduralLearningWorkV1::Reconcile { ref source } = claimed.work else {
        panic!("expected Reconcile work");
    };
    let page_ts = now + 3;
    let mut checkpoint = ProceduralReconciliationCheckpointV1::begin(
        source,
        &root,
        ProceduralReconciliationManifestPinsV1 {
            agent_tool: ProceduralReconciliationManifestPinV1::Absent,
            runtime_skill: ProceduralReconciliationManifestPinV1::Absent,
        },
        page_ts,
    )
    .unwrap();
    checkpoint.page_number = 1;
    checkpoint.cursor = ProceduralReconciliationCursorV1::Complete;
    checkpoint.content_digest = checkpoint.canonical_digest().unwrap();
    checkpoint.validate_for(source).unwrap();

    let authority =
        ProceduralReconciliationPageAuthorityV1::for_claim(&claimed, "actor-cp").unwrap();
    let paged = claimed
        .continue_reconciliation(
            checkpoint.clone(),
            authority.clone(),
            "reconciler-1",
            claimed.lease_epoch,
            page_ts,
        )
        .unwrap();
    let intent = authority.intent_digest(&checkpoint).unwrap();
    let tx_id = digest_serialized("cp_tx", &(&rec_job_id, &intent), "test").unwrap();
    let effect_digest = digest_serialized("cp_eff", &checkpoint.content_digest, "test").unwrap();
    let receipt = MemoryMutationReceipt::new(
        authority.operation.clone(),
        intent,
        effect_digest.clone(),
        tx_id,
        MemoryMutationEffect::Changed,
        1,
        page_ts,
    )
    .unwrap();
    receipt.validate_contract().unwrap();
    receipt.business_result_digest().unwrap();

    // Persist paged job + matching single receipt.
    let mut seed = WriteBatch::new("seed_paged_job")
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    seed.mutations.push(put_json(
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        &paged.job_id,
        encode(&paged, "test").unwrap(),
    ));
    seed.mutations.push(put_json(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &authority.operation.storage_key(),
        encode(&receipt, "test").unwrap(),
    ));
    storage.commit(seed).unwrap();

    // Positive control: read_job_in_snapshot succeeds with valid single receipt.
    let loaded = storage
        .with_snapshot(|snap| read_job_in_snapshot(snap, &paged.job_id))
        .unwrap()
        .unwrap();
    assert_eq!(loaded, paged);

    // Negative control 1 (F1): tampered intent_digest fails with procedural_reconciliation_checkpoint_proof.
    let mut bad_intent_receipt = receipt.clone();
    bad_intent_receipt.intent_digest = format!("sha256:{}", "e".repeat(64));
    bad_intent_receipt.validate_contract().unwrap();
    let mut b1 = WriteBatch::new("tamper_cp_intent")
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    b1.mutations.push(put_json(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &authority.operation.storage_key(),
        encode(&bad_intent_receipt, "test").unwrap(),
    ));
    storage.commit(b1).unwrap();
    let err1 = storage.with_snapshot(|snap| read_job_in_snapshot(snap, &paged.job_id));
    assert!(
        matches!(err1, Err(Error::Config { ref stage, .. }) if *stage == "procedural_reconciliation_checkpoint_proof"),
        "expected checkpoint intent mismatch rejection, got: {err1:?}"
    );

    // Negative control 2 (F4): illegal business_result on ProceduralLearning fails business_result_digest().
    let mut bad_business_receipt = receipt.clone();
    bad_business_receipt.business_result = Some(MemoryMutationBusinessResult::VisualWithdrawal {
        owner_effect_digest: effect_digest,
        deleted: true,
        redacted_turns: 0,
    });
    bad_business_receipt.validate_contract().unwrap();
    let mut b2 = WriteBatch::new("tamper_cp_business_result")
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    b2.mutations.push(put_json(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &authority.operation.storage_key(),
        encode(&bad_business_receipt, "test").unwrap(),
    ));
    storage.commit(b2).unwrap();
    let err2 = storage.with_snapshot(|snap| read_job_in_snapshot(snap, &paged.job_id));
    assert!(
        matches!(err2, Err(Error::Config { ref stage, ref message })
            if *stage == "memory_write_transaction_repair_required"
                && message == "mutation_business_result_mismatch"),
        "expected business_result_digest rejection, got: {err2:?}"
    );

    // Negative control 3 (F1): missing receipt fails with procedural_reconciliation_checkpoint_proof.
    let mut b3 = WriteBatch::new("delete_cp_receipt")
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    b3.mutations.push(Mutation::DeleteJson {
        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
        key: authority.operation.storage_key(),
    });
    storage.commit(b3).unwrap();
    let err3 = storage.with_snapshot(|snap| read_job_in_snapshot(snap, &paged.job_id));
    assert!(
        matches!(err3, Err(Error::Config { ref stage, .. }) if *stage == "procedural_reconciliation_checkpoint_proof"),
        "expected missing checkpoint receipt rejection, got: {err3:?}"
    );
}

//! Unit, negative, replay, and SQLite WAL/`DeleteStrict` tests for Stage
//! S-2c-2b-2a (`method_promotion`, `method_state`, `method_reconciliation`,
//! `reconciliation`, `reconciliation_support`, `completion`, and single-receipt
//! `business_result_digest()` + `source_dependents_verify` hardening).

use std::collections::BTreeMap;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    canonical_turn_learning_digest, post_turn_governance_turn_header_digest,
    AdmittedAgentToolEvidenceV1, CanonicalTurnDelta, ConversationKey, ConversationScope,
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GovernedOwnerRevisionRef, IngressKind,
    MemoryMutationBusinessResult, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryMutationReceipt, MemoryPrivacyClass,
    MemoryTurnDeliveryStatus, MemoryTurnProtocol, MemoryTurnSource, MethodContentRefV1,
    MethodTaskContributionRefV1, PostTurnGovernanceExecutionBindingV1,
    PostTurnGovernanceIdentityV2, PostTurnGovernanceJob, PostTurnGovernancePrivacyAuthorityV1,
    PostTurnLearningEvidenceV3, ProceduralAppliedOwnerBindingV1,
    ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackAuthorityV2,
    ProceduralFeedbackErrorClassV1, ProceduralFeedbackIdentityV1, ProceduralFeedbackJobStatusV1,
    ProceduralFeedbackJobV2, ProceduralLearningReceiptV1, ProceduralLearningWorkV1,
    ProceduralProducerBindingV1, ProceduralProducerClaimsV1, ProceduralProducerPrincipalV1,
    ProceduralProducerScopeV1, ProceduralProducerSourceAuthorityV1, ProceduralProducerSpecV1,
    ProceduralProducerStateV1, ProceduralReconciliationBlockV1,
    ProceduralReconciliationCheckpointV1, ProceduralReconciliationCursorV1,
    ProceduralReconciliationManifestPinV1, ProceduralReconciliationManifestPinsV1,
    ProceduralReconciliationOwnerProofV1, ProceduralReconciliationPageAuthorityV1,
    ProceduralReconciliationReadDispositionV1, ProceduralReconciliationReceiptV1,
    ProceduralReconciliationTriggerV1, ProceduralReconciliationWorkV1, ProceduralSourcePostImageV1,
    ProceduralSourceSensitivity, ProceduralSourceTransitionV1, ProceduralSubjectScopeV1,
    ProceduralSubjectValidityRootV1, ProceduralSubjectValidityStateV1, ToolExecutionFactV1,
    ToolExecutionOutcome, ToolObservationDigest, TranscriptInputMessage, TranscriptLifecycleState,
    TranscriptTurnHeader, TranscriptTurnRecord, MAX_PROCEDURAL_SUBJECT_SCOPES,
    MEMORY_MUTATION_RECEIPT_NAMESPACE, POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
};
use bm_core::skills::{
    AgentToolExperienceBodyV1, AgentToolExperienceOwningScopeV1,
    AgentToolExperienceRetainedRevisionDigestV3, AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceStatus, AgentToolMethodSourceRefV2, AgentToolRegistryRef,
    AgentToolRegistryScope,
};
use bm_core::Error;

use crate::learning::MemoryProceduralReconciliationResumeRequest;
use crate::runtime::recall_store::procedural_receipts::{
    validate_feedback_application_completion_single_receipt,
    validate_reconciliation_checkpoint_commitment,
    validate_reconciliation_completion_single_receipt,
};
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;

use super::completion::{
    complete_procedural_feedback_job, ProceduralFeedbackCompletionInput,
    ProceduralFeedbackCompletionOutcome,
};
use super::control_cascades::plan_transcript_control_in_snapshot;
use super::feedback_common::{
    read_job_in_snapshot, read_required_subject_root_in_snapshot, read_scope_index_in_snapshot,
    validate_persisted_reconciliation_checkpoint_in_snapshot,
};
use super::job_lifecycle::{
    claim_procedural_feedback_job, ensure_post_turn_learning_intents, retry_procedural_feedback_job,
};
use super::method_reconciliation::validate_method_reconciliation_checkpoint;
use super::method_state::{
    method_predecessor_withdrawn_task_refs, validate_method_application_state,
    validate_new_applied_post_images,
};
use super::producer::control_procedural_producer;
use super::reconciliation::{
    commit_reconciliation_page, replay_reconciliation_page, resume_reconciliation_capacity,
    ProceduralReconciliationPageAction, ProceduralReconciliationPageInput,
};
use super::source_dependents_verify::validate_source_dependents_image_in_snapshot;
use super::{
    current_unix_secs, digest_serialized, encode, put_json,
    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    PROCEDURAL_FEEDBACK_JOB_NAMESPACE, PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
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
        "bm_proc_s2c2b2a_{label}_{}_{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("proc.sqlite3");
    let cfg = StoreBackendConfig::sqlite(&db, crate::runtime::test_host_profile())
        .unwrap()
        .with_sqlite_journal_mode(mode);
    (MemoryStorage::open(cfg).unwrap(), dir)
}

fn scope_for(space: &str, subject: &str, channel: &str, chat: &str) -> StoreEventScope {
    StoreEventScope::new(subject, "owner", channel, chat)
        .with_memory_space(space)
        .with_subject(subject)
}

fn budget_for(storage: &MemoryStorage, now: u64) -> RuntimeBudgetReport {
    storage.runtime_budget(now)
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
    let proof = super::feedback_core_tests::build_test_producer_intake_proof(
        storage, space, &evidence, now,
    );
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
    let procedural = ProceduralFeedbackJobV2::pending(
        ProceduralFeedbackIdentityV1::new(
            &header.key.memory_space_id,
            &header.mounted_subject_id,
            &header.key.channel_id,
            chat,
            &header.key.conversation_id,
            &header.turn_id,
        )
        .unwrap(),
        header.turn_seq,
        transcript_digest,
        evidence.learning_evidence_digest.clone(),
        1,
        3,
        now,
    )
    .unwrap();
    (semantic, procedural)
}

fn method_fixture(
    status: AgentToolExperienceStatus,
) -> (
    ProceduralFeedbackJobV2,
    AgentToolExperienceRevisionMaterialV4,
) {
    let job = ProceduralFeedbackJobV2::pending(
        ProceduralFeedbackIdentityV1::new(
            "space:test",
            "subject:test",
            "channel:test",
            "chat:test",
            "conversation:test",
            "turn:test",
        )
        .unwrap(),
        1,
        format!("sha256:{}", "a".repeat(64)),
        format!("sha256:{}", "b".repeat(64)),
        1,
        3,
        100,
    )
    .unwrap();
    let mut body = AgentToolExperienceBodyV1::Method {
        task_signature: "verify-checksum".into(),
        procedure: "1. Calculate the checksum of the file and compare it with the authenticated expected checksum.\n2. Verify equality before accepting the file; reject the file and report failure when they differ.".into(),
        constraints: Vec::new(),
        sources: Vec::new(),
        usage_contributions: Vec::new(),
    };
    let digest = body.method_content_digest().unwrap().unwrap();
    if let AgentToolExperienceBodyV1::Method { sources, .. } = &mut body {
        sources.push(AgentToolMethodSourceRefV2::ProducerDeclaration {
            source_job_id: job.job_id.clone(),
            method_id: "checksum-method".into(),
            method_digest: digest,
            execution_refs: Vec::new(),
        });
    }
    let material = AgentToolExperienceRevisionMaterialV4::build(
        "space:test",
        AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: "subject:test".into(),
        },
        "registry:test",
        AgentToolRegistryScope::Global,
        "tool:test",
        "schema:test",
        1,
        body,
        status,
        MemoryPrivacyClass::SharedWithSubject,
        100,
        101,
        None,
    )
    .unwrap();
    assert!(material.validate_contract().accepted);
    (job, material)
}

#[test]
fn method_application_rejects_active_without_task_evidence() {
    let (job, active_material) = method_fixture(AgentToolExperienceStatus::Active);
    let ledger = ProceduralFeedbackApplicationLedgerV3::build(
        &job,
        vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision: active_material.owner_revision_ref(),
            content_digest: active_material.content_digest.clone(),
        }],
        vec![],
        vec![],
        vec![],
        1,
        None,
        101,
    )
    .unwrap();
    let active_mutations = vec![put_json(
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        &active_material.physical_key,
        bm_core::compact_runtime::json::to_value(&active_material).unwrap(),
    )];
    let err = validate_new_applied_post_images(&ledger, &active_mutations).unwrap_err();
    assert!(
        matches!(
            err,
            Error::Conflict {
                stage: "procedural_feedback_applied_post_image",
                ..
            }
        ),
        "a matching ledger digest must not authorize Active without adoption and independent task witnesses: {err:?}"
    );

    // Positive control: Candidate status with matching ledger binding succeeds.
    let (cand_job, cand_material) = method_fixture(AgentToolExperienceStatus::Candidate);
    let cand_ledger = ProceduralFeedbackApplicationLedgerV3::build(
        &cand_job,
        vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision: cand_material.owner_revision_ref(),
            content_digest: cand_material.content_digest.clone(),
        }],
        vec![],
        vec![],
        vec![],
        1,
        None,
        101,
    )
    .unwrap();
    let cand_mutations = vec![put_json(
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        &cand_material.physical_key,
        bm_core::compact_runtime::json::to_value(&cand_material).unwrap(),
    )];
    validate_new_applied_post_images(&cand_ledger, &cand_mutations).unwrap();
}

#[test]
fn ordinary_method_feedback_cannot_drop_retained_task_references() {
    let (job, original) = method_fixture(AgentToolExperienceStatus::Candidate);
    let reference = MethodTaskContributionRefV1 {
        contribution_id: format!("sha256:{}", "1".repeat(64)),
        content_digest: format!("sha256:{}", "2".repeat(64)),
        source_job_id: "previous-task-job".into(),
        method: MethodContentRefV1 {
            memory_space_id: original.memory_space_id.clone(),
            mounted_subject_id: original.owning_scope.mounted_subject_id().into(),
            registry_ref: AgentToolRegistryRef::new(&original.registry_id, "registry-fingerprint"),
            tool_id: original.tool_id.clone(),
            schema_fingerprint: original.schema_fingerprint.clone(),
            owner_revision: original.owner_revision_ref(),
            content_digest: original.content_digest.clone(),
        },
        method_content_digest: original.body.method_content_digest().unwrap().unwrap(),
    };
    let mut prior_body = original.body.clone();
    if let AgentToolExperienceBodyV1::Method {
        usage_contributions,
        ..
    } = &mut prior_body
    {
        usage_contributions.push(reference);
    }
    let build = |revision, body, status, predecessor| {
        AgentToolExperienceRevisionMaterialV4::build(
            &original.memory_space_id,
            original.owning_scope.clone(),
            &original.registry_id,
            original.registry_scope.clone(),
            &original.tool_id,
            &original.schema_fingerprint,
            revision,
            body,
            status,
            original.privacy_class,
            100,
            101,
            Some(predecessor),
        )
        .unwrap()
    };
    let previous = build(
        2,
        prior_body,
        AgentToolExperienceStatus::Stale,
        AgentToolExperienceRetainedRevisionDigestV3::from_material(&original).unwrap(),
    );
    let forged = build(
        3,
        original.body.clone(),
        AgentToolExperienceStatus::Active,
        AgentToolExperienceRetainedRevisionDigestV3::from_material(&previous).unwrap(),
    );
    let ledger = ProceduralFeedbackApplicationLedgerV3::build(
        &job,
        vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision: forged.owner_revision_ref(),
            content_digest: forged.content_digest.clone(),
        }],
        vec![],
        vec![],
        vec![],
        1,
        None,
        101,
    )
    .unwrap();
    let result = validate_method_application_state(&forged, &ledger, &job, |namespace, key| {
        assert_eq!(namespace, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE);
        assert_eq!(
            key, previous.physical_key,
            "dropping retained evidence must fail before unrelated source reads"
        );
        Ok(bm_core::compact_runtime::json::to_value(&previous).unwrap())
    });
    assert!(result.is_err());
}

#[test]
fn conservative_withdrawn_read_proof_cannot_authorize_task_evidence_erasure() {
    let (feedback, material) = method_fixture(AgentToolExperienceStatus::Candidate);
    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: material.memory_space_id.clone(),
        mounted_subject_id: material.owning_scope.mounted_subject_id().into(),
    };
    let root = ProceduralSubjectValidityRootV1::initialize(
        scope.clone(),
        ProceduralProducerScopeV1 {
            memory_space_id: scope.memory_space_id.clone(),
            mounted_subject_id: scope.mounted_subject_id.clone(),
            channel_id: "channel:test".into(),
            chat_id: "chat:test".into(),
        },
        MAX_PROCEDURAL_SUBJECT_SCOPES,
    )
    .unwrap();
    let owner =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "unrelated-source:test");
    let work = ProceduralReconciliationWorkV1 {
        scope,
        target_epoch: 2,
        trigger: ProceduralReconciliationTriggerV1::SourceChange {
            transaction_id: "unrelated-source-delete".into(),
            operation: None,
            changes: vec![ProceduralSourceTransitionV1 {
                owner_ref: owner.clone(),
                before: ProceduralSourcePostImageV1::Present {
                    revision: GovernedOwnerRevisionRef::try_new(owner, 1).unwrap(),
                    content_digest: format!("sha256:{}", "a".repeat(64)),
                },
                after: ProceduralSourcePostImageV1::Deleted,
            }],
        },
    };
    let root = root.begin(&work, MAX_PROCEDURAL_SUBJECT_SCOPES).unwrap();
    let claimed = ProceduralFeedbackJobV2::pending_work(
        ProceduralLearningWorkV1::Reconcile {
            source: work.clone(),
        },
        5,
        100,
    )
    .unwrap()
    .claim("worker", 200, 101)
    .unwrap();
    let mut checkpoint = ProceduralReconciliationCheckpointV1::begin(
        &work,
        &root,
        ProceduralReconciliationManifestPinsV1 {
            agent_tool: ProceduralReconciliationManifestPinV1::Absent,
            runtime_skill: ProceduralReconciliationManifestPinV1::Absent,
        },
        101,
    )
    .unwrap();
    checkpoint.page_number = 1;
    checkpoint.cursor = ProceduralReconciliationCursorV1::Complete;
    checkpoint.updated_at = 102;
    checkpoint
        .verified_owners
        .push(ProceduralReconciliationOwnerProofV1 {
            withdrawn_task_refs: Vec::new(),
            binding: ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                owner_revision: material.owner_revision_ref(),
                content_digest: material.content_digest.clone(),
            },
            disposition: ProceduralReconciliationReadDispositionV1::Withdrawn,
        });
    checkpoint.content_digest = checkpoint.canonical_digest().unwrap();
    let page =
        ProceduralReconciliationPageAuthorityV1::for_claim(&claimed, "subject:test").unwrap();
    let mut completed = claimed
        .continue_reconciliation(checkpoint.clone(), page, "worker", claimed.lease_epoch, 102)
        .unwrap();
    let operation = MemoryMutationOperationIdentity::new(
        "completed-withdrawal",
        "space:test",
        "subject:test",
        "subject:test",
        MemoryMutationOperationKind::ProceduralLearning,
    )
    .unwrap();
    let intent = format!("sha256:{}", "b".repeat(64));
    let transaction_id = format!("sha256:{}", "c".repeat(64));
    let receipt = ProceduralReconciliationReceiptV1 {
        schema_version: 1,
        work: work.reference().unwrap(),
        operation_id: "completed-withdrawal".into(),
        transaction_id: transaction_id.clone(),
        mutation_receipt_key: operation.storage_key(),
        plan_digest: intent.clone(),
        post_image_digest: digest_serialized(
            "procedural_reconciliation_post_image_v1",
            &(&checkpoint.content_digest, &checkpoint.current_manifests),
            "test",
        )
        .unwrap(),
        checkpoint_digest: checkpoint.content_digest.clone(),
        completed_at: 103,
    };
    completed.status = ProceduralFeedbackJobStatusV1::Succeeded;
    completed.state_revision += 1;
    completed.next_attempt_at = None;
    completed.updated_at = 103;
    completed.terminal_at = Some(103);
    completed.receipt = Some(ProceduralLearningReceiptV1::Reconcile {
        receipt: receipt.clone(),
    });
    completed.validate().unwrap();
    let mutation = MemoryMutationReceipt::new(
        operation.clone(),
        intent,
        format!("sha256:{}", "d".repeat(64)),
        transaction_id,
        MemoryMutationEffect::Changed,
        2,
        103,
    )
    .unwrap();
    validate_reconciliation_completion_single_receipt(&completed, &mutation).unwrap();
    let root = root
        .complete(
            &work,
            receipt.canonical_digest().unwrap(),
            MAX_PROCEDURAL_SUBJECT_SCOPES,
        )
        .unwrap();
    let application = ProceduralFeedbackApplicationLedgerV3::build(
        &feedback,
        vec![],
        vec![],
        vec![],
        vec![],
        2,
        Some(completed.job_id.clone()),
        104,
    )
    .unwrap();
    let docs = BTreeMap::from([
        (
            (
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.to_owned(),
                root.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(root).unwrap(),
        ),
        (
            (
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_owned(),
                completed.job_id.clone(),
            ),
            bm_core::compact_runtime::json::to_value(&completed).unwrap(),
        ),
        (
            (
                MEMORY_MUTATION_RECEIPT_NAMESPACE.to_owned(),
                operation.storage_key(),
            ),
            bm_core::compact_runtime::json::to_value(&mutation).unwrap(),
        ),
    ]);
    let result =
        method_predecessor_withdrawn_task_refs(&material, &application, &mut |namespace, key| {
            docs.get(&(namespace.into(), key.into()))
                .cloned()
                .ok_or_else(|| Error::config("test", "missing exact proof"))
        });
    assert!(
        result.unwrap().is_empty(),
        "an exact completed conservative read withdrawal cannot authorize erasing task evidence"
    );

    // Missing single receipt must fail.
    let mut without_receipt = docs.clone();
    without_receipt.remove(&(
        MEMORY_MUTATION_RECEIPT_NAMESPACE.to_owned(),
        operation.storage_key(),
    ));
    assert!(method_predecessor_withdrawn_task_refs(
        &material,
        &application,
        &mut |namespace, key| {
            without_receipt
                .get(&(namespace.into(), key.into()))
                .cloned()
                .ok_or_else(|| Error::config("test", "missing single receipt"))
        }
    )
    .is_err());

    // Tampered business_result on single receipt must be rejected by business_result_digest().
    let mut bad_receipt = mutation.clone();
    bad_receipt.business_result = Some(MemoryMutationBusinessResult::VisualWithdrawal {
        owner_effect_digest: format!("sha256:{}", "e".repeat(64)),
        deleted: true,
        redacted_turns: 1,
    });
    let mut bad_docs = docs.clone();
    bad_docs.insert(
        (
            MEMORY_MUTATION_RECEIPT_NAMESPACE.to_owned(),
            operation.storage_key(),
        ),
        bm_core::compact_runtime::json::to_value(&bad_receipt).unwrap(),
    );
    let bad_err =
        method_predecessor_withdrawn_task_refs(&material, &application, &mut |namespace, key| {
            bad_docs
                .get(&(namespace.into(), key.into()))
                .cloned()
                .ok_or_else(|| Error::config("test", "missing doc"))
        })
        .unwrap_err();
    assert!(
        matches!(
            bad_err,
            Error::Config {
                stage: "memory_write_transaction_repair_required",
                ref message,
            } if message == "mutation_business_result_mismatch"
        ),
        "tampered business_result must fail canonical digest verification: {bad_err:?}"
    );

    // Wrong epoch must fail.
    let wrong_epoch = ProceduralFeedbackApplicationLedgerV3::build(
        &feedback,
        vec![],
        vec![],
        vec![],
        vec![],
        3,
        Some(completed.job_id.clone()),
        104,
    )
    .unwrap();
    assert!(method_predecessor_withdrawn_task_refs(
        &material,
        &wrong_epoch,
        &mut |namespace, key| {
            docs.get(&(namespace.into(), key.into()))
                .cloned()
                .ok_or_else(|| Error::config("test", "missing exact epoch"))
        }
    )
    .is_err());

    // Future completion timestamp must fail.
    let before_completion = ProceduralFeedbackApplicationLedgerV3::build(
        &feedback,
        vec![],
        vec![],
        vec![],
        vec![],
        2,
        Some(completed.job_id.clone()),
        102,
    )
    .unwrap();
    assert!(method_predecessor_withdrawn_task_refs(
        &material,
        &before_completion,
        &mut |namespace, key| {
            docs.get(&(namespace.into(), key.into()))
                .cloned()
                .ok_or_else(|| Error::config("test", "missing exact proof"))
        }
    )
    .is_err());
}

#[test]
fn reconciliation_receipt_cannot_publish_active_method_without_task_proof() {
    let (_, material) = method_fixture(AgentToolExperienceStatus::Active);
    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: material.memory_space_id.clone(),
        mounted_subject_id: material.owning_scope.mounted_subject_id().into(),
    };
    let root = ProceduralSubjectValidityRootV1::initialize(
        scope.clone(),
        ProceduralProducerScopeV1 {
            memory_space_id: scope.memory_space_id.clone(),
            mounted_subject_id: scope.mounted_subject_id.clone(),
            channel_id: "channel:test".into(),
            chat_id: "chat:test".into(),
        },
        MAX_PROCEDURAL_SUBJECT_SCOPES,
    )
    .unwrap();
    let owner = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "source:test");
    let work = ProceduralReconciliationWorkV1 {
        scope: scope.clone(),
        target_epoch: 2,
        trigger: ProceduralReconciliationTriggerV1::SourceChange {
            transaction_id: "source-delete".into(),
            operation: None,
            changes: vec![ProceduralSourceTransitionV1 {
                owner_ref: owner.clone(),
                before: ProceduralSourcePostImageV1::Present {
                    revision: GovernedOwnerRevisionRef::try_new(owner, 1).unwrap(),
                    content_digest: format!("sha256:{}", "a".repeat(64)),
                },
                after: ProceduralSourcePostImageV1::Deleted,
            }],
        },
    };
    let root = root.begin(&work, MAX_PROCEDURAL_SUBJECT_SCOPES).unwrap();
    let claimed = ProceduralFeedbackJobV2::pending_work(
        ProceduralLearningWorkV1::Reconcile {
            source: work.clone(),
        },
        5,
        100,
    )
    .unwrap()
    .claim("worker", 200, 101)
    .unwrap();
    let mut checkpoint = ProceduralReconciliationCheckpointV1::begin(
        &work,
        &root,
        ProceduralReconciliationManifestPinsV1 {
            agent_tool: ProceduralReconciliationManifestPinV1::Absent,
            runtime_skill: ProceduralReconciliationManifestPinV1::Absent,
        },
        101,
    )
    .unwrap();
    checkpoint.page_number = 1;
    checkpoint.cursor = ProceduralReconciliationCursorV1::RuntimeSkill { after: None };
    checkpoint.updated_at = 102;
    checkpoint
        .verified_owners
        .push(ProceduralReconciliationOwnerProofV1 {
            withdrawn_task_refs: Vec::new(),
            binding: ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                owner_revision: material.owner_revision_ref(),
                content_digest: material.content_digest.clone(),
            },
            disposition: ProceduralReconciliationReadDispositionV1::Visible,
        });
    checkpoint.content_digest = checkpoint.canonical_digest().unwrap();
    let authority =
        ProceduralReconciliationPageAuthorityV1::for_claim(&claimed, "subject:test").unwrap();
    let intent = authority.intent_digest(&checkpoint).unwrap();
    let continued = claimed
        .continue_reconciliation(
            checkpoint.clone(),
            authority.clone(),
            "worker",
            claimed.lease_epoch,
            102,
        )
        .unwrap();
    let receipt = MemoryMutationReceipt::new(
        authority.operation.clone(),
        intent,
        format!("sha256:{}", "b".repeat(64)),
        format!("sha256:{}", "c".repeat(64)),
        MemoryMutationEffect::Changed,
        2,
        102,
    )
    .unwrap();
    validate_reconciliation_checkpoint_commitment(&continued, &receipt).unwrap();

    // Tampered business_result must be rejected by validate_reconciliation_checkpoint_commitment.
    let mut bad_receipt = receipt.clone();
    bad_receipt.business_result = Some(MemoryMutationBusinessResult::VisualWithdrawal {
        owner_effect_digest: format!("sha256:{}", "e".repeat(64)),
        deleted: true,
        redacted_turns: 1,
    });
    assert!(validate_reconciliation_checkpoint_commitment(&continued, &bad_receipt).is_err());

    let storage = open_in_memory();
    let mut seed = WriteBatch::new("seed-reconcile-checkpoint")
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    seed.mutations.push(put_json(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &authority.operation.storage_key(),
        encode(&receipt, "seed").unwrap(),
    ));
    seed.mutations.push(put_json(
        PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
        &root.physical_key,
        encode(&root, "seed").unwrap(),
    ));
    seed.mutations.push(put_json(
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        &material.physical_key,
        encode(&material, "seed").unwrap(),
    ));
    storage.commit(seed).unwrap();

    storage
        .with_snapshot(|snap| {
            validate_persisted_reconciliation_checkpoint_in_snapshot(snap, &continued)?;
            let err =
                validate_method_reconciliation_checkpoint(&scope, &checkpoint, |namespace, key| {
                    snap.get_json(namespace, key)?
                        .ok_or_else(|| Error::config("test", "missing doc"))
                })
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    Error::Conflict {
                        stage: "method_reconciliation_proof",
                        ..
                    }
                ),
                "valid page receipt cannot replace actual evidence for Active method: {err:?}"
            );
            Ok(())
        })
        .unwrap();
}

fn run_reconciliation_lifecycle_on(storage: &MemoryStorage) {
    let now = current_unix_secs();
    let space = "space-rec";
    let subject = "subject-rec";
    let channel = "cli";
    let chat = "chat-rec";
    let scope = scope_for(space, subject, channel, chat);

    let spec = sample_producer_spec(space, subject, channel, chat, "prod-rec");
    let prod_op = MemoryMutationOperationIdentity::new(
        "op-rec-prod",
        space,
        subject,
        "governor-a",
        MemoryMutationOperationKind::ProceduralProducerControl,
    )
    .unwrap();
    let (prod_binding, _prod_head, _replayed) = control_procedural_producer(
        storage,
        &scope,
        &budget_for(storage, now),
        prod_op,
        spec,
        ProceduralProducerStateV1::Active,
        None,
        now,
        &[],
    )
    .unwrap();

    let (header, evidence) = seed_settled_turn_header(
        storage,
        space,
        subject,
        channel,
        chat,
        "conv-rec",
        "turn-rec-1",
        1,
        &prod_binding,
        now,
    );
    let (sem_job, proc_job) = build_jobs_for_turn(&header, &evidence, chat, now);
    ensure_post_turn_learning_intents(
        storage,
        &scope,
        &budget_for(storage, now),
        &sem_job,
        Some(&proc_job),
        now,
        &[],
    )
    .unwrap();

    // Trigger transcript withdrawal to spawn a real reconciliation job + subject validity root.
    let mut withdrawn = header.clone();
    withdrawn.lifecycle_state = TranscriptLifecycleState::RawDeleted;
    withdrawn.updated_at = now + 1;
    let source_key = TranscriptTurnHeader::storage_key_for(&header.key, subject, &header.turn_id);
    let mut withdraw_batch = WriteBatch::new("tx-rec-withdraw");
    withdraw_batch.preconditions.push(Precondition::JsonExact {
        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
        key: source_key.clone(),
        expected: encode(&header, "test").unwrap(),
    });
    withdraw_batch.mutations.push(put_json(
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        &source_key,
        encode(&withdrawn, "test").unwrap(),
    ));
    let lifecycle_op = MemoryMutationOperationIdentity::new(
        "op-rec-withdraw",
        space,
        subject,
        subject,
        MemoryMutationOperationKind::ProceduralLifecycle,
    )
    .unwrap();
    let capacity = storage.capacity();
    let planned_batch = storage
        .with_snapshot(|snap| {
            plan_transcript_control_in_snapshot(
                snap,
                &scope,
                &mut withdraw_batch,
                Some(&lifecycle_op),
                now + 1,
                capacity,
            )?;
            Ok(withdraw_batch)
        })
        .unwrap();
    storage.commit(planned_batch).unwrap();

    let root_key = ProceduralSubjectScopeV1 {
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
    }
    .root_key()
    .unwrap();
    let root = storage
        .with_snapshot(|snap| read_required_subject_root_in_snapshot(snap, &root_key, "test"))
        .unwrap();
    let rec_work_ref = root.retained_work.last().unwrap().clone();
    let rec_job_id = rec_work_ref.job_id.clone();

    // Claim reconciliation job.
    let claimed = claim_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 10),
        &rec_job_id,
        "worker-rec",
        now + 300,
        now + 10,
    )
    .unwrap();
    assert_eq!(claimed.status, ProceduralFeedbackJobStatusV1::Leased);
    let ProceduralLearningWorkV1::Reconcile { source } = &claimed.work else {
        panic!("expected Reconcile job");
    };
    let pins = ProceduralReconciliationManifestPinsV1 {
        agent_tool: ProceduralReconciliationManifestPinV1::Absent,
        runtime_skill: ProceduralReconciliationManifestPinV1::Absent,
    };

    // Uncommitted replay returns None.
    assert!(
        replay_reconciliation_page(storage, &scope, &claimed, "worker-rec", "subject-rec")
            .unwrap()
            .is_none()
    );

    // 1) RestartSnapshot action + idempotent replay.
    let restart_cp =
        ProceduralReconciliationCheckpointV1::begin(source, &root, pins.clone(), now + 11).unwrap();
    let restarted = commit_reconciliation_page(
        storage,
        &scope,
        &budget_for(storage, now + 11),
        ProceduralReconciliationPageInput {
            claimed_job: claimed.clone(),
            lease_owner: "worker-rec".into(),
            actor_subject_id: subject.into(),
            checkpoint: restart_cp.clone(),
            mutations: Vec::new(),
            preconditions: Vec::new(),
            action: ProceduralReconciliationPageAction::RestartSnapshot,
            now: now + 11,
        },
    )
    .unwrap();
    assert!(!restarted.completed);
    assert!(!restarted.replayed);
    assert_eq!(
        restarted.job.status,
        ProceduralFeedbackJobStatusV1::ReadyToContinue
    );
    let restart_replay =
        replay_reconciliation_page(storage, &scope, &claimed, "worker-rec", subject)
            .unwrap()
            .expect("committed restart must replay");
    assert!(restart_replay.replayed);
    assert_eq!(restart_replay.job, restarted.job);

    // Re-claim after RestartSnapshot (which transitions to ReadyToContinue).
    let claimed_for_block = claim_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 11),
        &restarted.job.job_id,
        "worker-rec",
        now + 300,
        now + 11,
    )
    .unwrap();

    // 2) Capacity block -> resume_reconciliation_capacity -> replay & conflict fence.
    let blocked = retry_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 12),
        &claimed_for_block.job_id,
        "worker-rec",
        claimed_for_block.lease_epoch,
        ProceduralFeedbackErrorClassV1::BudgetExceeded,
        now + 12,
    )
    .unwrap();
    assert_eq!(
        blocked.status,
        ProceduralFeedbackJobStatusV1::BlockedCapacity
    );
    let blocked_root = storage
        .with_snapshot(|snap| read_required_subject_root_in_snapshot(snap, &root_key, "test"))
        .unwrap();
    assert!(matches!(
        blocked_root.state,
        ProceduralSubjectValidityStateV1::Blocked {
            reason: ProceduralReconciliationBlockV1::Capacity,
            ..
        }
    ));

    // Stale expected_state_revision must fail.
    let resume_stale_op = MemoryMutationOperationIdentity::new(
        "op-resume-stale",
        space,
        subject,
        subject,
        MemoryMutationOperationKind::ProceduralLearning,
    )
    .unwrap();
    assert!(resume_reconciliation_capacity(
        storage,
        &scope,
        &budget_for(storage, now + 13),
        resume_stale_op,
        MemoryProceduralReconciliationResumeRequest {
            operation_id: "op-resume-stale".into(),
            job_id: blocked.job_id.clone(),
            expected_state_revision: blocked.state_revision - 1,
        },
        now + 13,
    )
    .is_err());

    let resume_op = MemoryMutationOperationIdentity::new(
        "op-resume-1",
        space,
        subject,
        subject,
        MemoryMutationOperationKind::ProceduralLearning,
    )
    .unwrap();
    let resumed = resume_reconciliation_capacity(
        storage,
        &scope,
        &budget_for(storage, now + 14),
        resume_op.clone(),
        MemoryProceduralReconciliationResumeRequest {
            operation_id: "op-resume-1".into(),
            job_id: blocked.job_id.clone(),
            expected_state_revision: blocked.state_revision,
        },
        now + 14,
    )
    .unwrap();
    assert!(!resumed.replayed);
    assert_eq!(
        resumed.job.status,
        ProceduralFeedbackJobStatusV1::ReadyToContinue
    );

    // Exact replay succeeds.
    let resumed_replay = resume_reconciliation_capacity(
        storage,
        &scope,
        &budget_for(storage, now + 15),
        resume_op.clone(),
        MemoryProceduralReconciliationResumeRequest {
            operation_id: "op-resume-1".into(),
            job_id: blocked.job_id.clone(),
            expected_state_revision: blocked.state_revision,
        },
        now + 15,
    )
    .unwrap();
    assert!(resumed_replay.replayed);
    assert_eq!(resumed_replay.job, resumed.job);

    // Same op identity with mutated expected_state_revision conflicts.
    assert!(resume_reconciliation_capacity(
        storage,
        &scope,
        &budget_for(storage, now + 15),
        resume_op,
        MemoryProceduralReconciliationResumeRequest {
            operation_id: "op-resume-1".into(),
            job_id: blocked.job_id.clone(),
            expected_state_revision: blocked.state_revision + 1,
        },
        now + 15,
    )
    .is_err());

    // 3) Re-claim, Advance page 1 (AgentTool -> RuntimeSkill), Advance page 2 (-> Complete) + replay, then Publish.
    let claimed_page_1 = claim_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 20),
        &rec_job_id,
        "worker-rec-2",
        now + 300,
        now + 20,
    )
    .unwrap();
    let mut page_1_cp = claimed_page_1
        .checkpoint
        .clone()
        .expect("resumed job must carry initial checkpoint");
    page_1_cp.page_number = 1;
    page_1_cp.cursor = ProceduralReconciliationCursorV1::RuntimeSkill { after: None };
    page_1_cp.updated_at = now + 21;
    page_1_cp.content_digest = page_1_cp.canonical_digest().unwrap();

    let page_1 = commit_reconciliation_page(
        storage,
        &scope,
        &budget_for(storage, now + 21),
        ProceduralReconciliationPageInput {
            claimed_job: claimed_page_1,
            lease_owner: "worker-rec-2".into(),
            actor_subject_id: subject.into(),
            checkpoint: page_1_cp.clone(),
            mutations: Vec::new(),
            preconditions: Vec::new(),
            action: ProceduralReconciliationPageAction::Advance,
            now: now + 21,
        },
    )
    .unwrap();
    assert!(!page_1.completed);
    assert!(!page_1.replayed);
    validate_reconciliation_checkpoint_commitment(&page_1.job, &page_1.receipt).unwrap();

    let claimed_page_2 = claim_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 21),
        &rec_job_id,
        "worker-rec-2",
        now + 300,
        now + 21,
    )
    .unwrap();
    let mut advance_cp = page_1_cp;
    advance_cp.page_number = 2;
    advance_cp.cursor = ProceduralReconciliationCursorV1::Complete;
    advance_cp.updated_at = now + 22;
    advance_cp.content_digest = advance_cp.canonical_digest().unwrap();

    let advanced = commit_reconciliation_page(
        storage,
        &scope,
        &budget_for(storage, now + 22),
        ProceduralReconciliationPageInput {
            claimed_job: claimed_page_2.clone(),
            lease_owner: "worker-rec-2".into(),
            actor_subject_id: subject.into(),
            checkpoint: advance_cp.clone(),
            mutations: Vec::new(),
            preconditions: Vec::new(),
            action: ProceduralReconciliationPageAction::Advance,
            now: now + 22,
        },
    )
    .unwrap();
    assert!(!advanced.completed);
    assert!(!advanced.replayed);
    validate_reconciliation_checkpoint_commitment(&advanced.job, &advanced.receipt).unwrap();

    // Replay Advance via commit_reconciliation_page.
    let advanced_replay = commit_reconciliation_page(
        storage,
        &scope,
        &budget_for(storage, now + 22),
        ProceduralReconciliationPageInput {
            claimed_job: claimed_page_2,
            lease_owner: "worker-rec-2".into(),
            actor_subject_id: subject.into(),
            checkpoint: advance_cp.clone(),
            mutations: Vec::new(),
            preconditions: Vec::new(),
            action: ProceduralReconciliationPageAction::Advance,
            now: now + 22,
        },
    )
    .unwrap();
    assert!(advanced_replay.replayed);
    assert_eq!(advanced_replay.job, advanced.job);

    // Re-claim ReadyToContinue job, then Publish completed checkpoint -> Succeeded & root ready.
    let claimed_for_publish = claim_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 23),
        &advanced.job.job_id,
        "worker-rec-2",
        now + 300,
        now + 23,
    )
    .unwrap();
    let published = commit_reconciliation_page(
        storage,
        &scope,
        &budget_for(storage, now + 23),
        ProceduralReconciliationPageInput {
            claimed_job: claimed_for_publish.clone(),
            lease_owner: "worker-rec-2".into(),
            actor_subject_id: subject.into(),
            checkpoint: advance_cp,
            mutations: Vec::new(),
            preconditions: Vec::new(),
            action: ProceduralReconciliationPageAction::Publish,
            now: now + 23,
        },
    )
    .unwrap();
    assert!(published.completed);
    assert!(!published.replayed);
    assert_eq!(
        published.job.status,
        ProceduralFeedbackJobStatusV1::Succeeded
    );
    validate_reconciliation_completion_single_receipt(&published.job, &published.receipt).unwrap();

    let pub_replay = replay_reconciliation_page(
        storage,
        &scope,
        &claimed_for_publish,
        "worker-rec-2",
        subject,
    )
    .unwrap()
    .expect("published page must replay");
    assert!(pub_replay.completed);
    assert!(pub_replay.replayed);

    let final_root = storage
        .with_snapshot(|snap| read_required_subject_root_in_snapshot(snap, &root_key, "test"))
        .unwrap();
    assert!(final_root
        .permits_learning_reads(MAX_PROCEDURAL_SUBJECT_SCOPES)
        .unwrap());

    // Tampering Publish receipt transaction_id while keeping mutation_receipt_key intact
    // must fail closed via validate_reconciliation_completion_single_receipt.
    let mut bad_tx_receipt = published.receipt.clone();
    bad_tx_receipt.transaction_id = format!("sha256:{}", "e".repeat(64));
    let mut tamper_tx = WriteBatch::new("tamper-publish-tx-id")
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    tamper_tx.mutations.push(put_json(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &bad_tx_receipt.identity.storage_key(),
        encode(&bad_tx_receipt, "test").unwrap(),
    ));
    storage.commit(tamper_tx).unwrap();
    assert!(replay_reconciliation_page(
        storage,
        &scope,
        &claimed_for_publish,
        "worker-rec-2",
        subject,
    )
    .is_err());

    // Tampering Publish receipt timestamp must fail closed on replay_reconciliation_page.
    let mut bad_pub_receipt = published.receipt.clone();
    bad_pub_receipt.committed_at_unix_secs += 1;
    let mut tamper_pub = WriteBatch::new("tamper-publish-receipt")
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    tamper_pub.mutations.push(put_json(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &bad_pub_receipt.identity.storage_key(),
        encode(&bad_pub_receipt, "test").unwrap(),
    ));
    storage.commit(tamper_pub).unwrap();
    assert!(replay_reconciliation_page(
        storage,
        &scope,
        &claimed_for_publish,
        "worker-rec-2",
        subject,
    )
    .is_err());
}

#[test]
fn reconciliation_page_advance_publish_replay_restart_and_capacity_resume() {
    #[cfg_attr(not(feature = "sqlite-store"), allow(unused_mut))]
    let mut backends: Vec<(MemoryStorage, Option<std::path::PathBuf>)> =
        vec![(open_in_memory(), None)];
    #[cfg(feature = "sqlite-store")]
    {
        let (wal, wal_dir) =
            open_sqlite_with_mode("rec_wal", crate::storage::error::SqliteJournalMode::Wal);
        let (strict, strict_dir) = open_sqlite_with_mode(
            "rec_strict",
            crate::storage::error::SqliteJournalMode::DeleteStrict,
        );
        backends.push((wal, Some(wal_dir)));
        backends.push((strict, Some(strict_dir)));
    }
    for (storage, dir) in backends {
        run_reconciliation_lifecycle_on(&storage);
        drop(storage);
        if let Some(dir) = dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn run_feedback_completion_on(storage: &MemoryStorage) {
    let now = current_unix_secs();
    let space = "space-comp";
    let subject = "subject-comp";
    let channel = "cli";
    let chat = "chat-comp";
    let scope = scope_for(space, subject, channel, chat);

    let spec = sample_producer_spec(space, subject, channel, chat, "prod-comp");
    let prod_op = MemoryMutationOperationIdentity::new(
        "op-comp-prod",
        space,
        subject,
        "governor-a",
        MemoryMutationOperationKind::ProceduralProducerControl,
    )
    .unwrap();
    let (prod_binding, _prod_receipt, _replayed) = control_procedural_producer(
        storage,
        &scope,
        &budget_for(storage, now),
        prod_op,
        spec,
        ProceduralProducerStateV1::Active,
        None,
        now,
        &[],
    )
    .unwrap();

    let (header, evidence) = seed_settled_turn_header(
        storage,
        space,
        subject,
        channel,
        chat,
        "conv-comp",
        "turn-comp-1",
        1,
        &prod_binding,
        now,
    );
    let (sem_job, proc_job) = build_jobs_for_turn(&header, &evidence, chat, now);
    ensure_post_turn_learning_intents(
        storage,
        &scope,
        &budget_for(storage, now),
        &sem_job,
        Some(&proc_job),
        now,
        &[],
    )
    .unwrap();

    let claimed = claim_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 5),
        &proc_job.job_id,
        "worker-comp",
        now + 300,
        now + 5,
    )
    .unwrap();

    let source_key = TranscriptTurnHeader::storage_key_for(&header.key, subject, &header.turn_id);
    let source_pre = Precondition::JsonExact {
        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
        key: source_key,
        expected: encode(&header, "test").unwrap(),
    };
    let prod_head_key = prod_binding.spec.binding_key().unwrap();
    let head_value = storage
        .with_snapshot(|snap| {
            snap.get_json(PROCEDURAL_PRODUCER_HEAD_NAMESPACE, &prod_head_key)?
                .ok_or_else(|| Error::not_found("test", "producer head"))
        })
        .unwrap();
    let head_pre = Precondition::JsonExact {
        namespace: PROCEDURAL_PRODUCER_HEAD_NAMESPACE.to_string(),
        key: prod_head_key,
        expected: head_value,
    };
    let reason_digest = format!("sha256:{}", "7".repeat(64));

    // Negative 1: missing exact producer head precondition must conflict.
    let missing_head_err = complete_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 10),
        ProceduralFeedbackCompletionInput {
            job_id: claimed.job_id.clone(),
            lease_owner: "worker-comp".into(),
            lease_epoch: claimed.lease_epoch,
            operation_id: "op-comp-missing-head".into(),
            actor_subject_id: subject.into(),
            experience_mutations: Vec::new(),
            experience_preconditions: vec![source_pre.clone()],
            applied_owner_bindings: Vec::new(),
            accepted_count: 0,
            partially_accepted_count: 0,
            method_dispositions: Vec::new(),
            deferred_count: 1,
            rejected_count: 0,
            changed_count: 0,
            reason_digest: reason_digest.clone(),
            completed_at: now + 10,
        },
    )
    .unwrap_err();
    assert!(
        matches!(missing_head_err, Error::Conflict { ref message, .. } if message.contains("producer head")),
        "missing producer head fence must fail with Conflict: {missing_head_err:?}"
    );

    // Negative 2: bad count accounting fails InvalidInput.
    let bad_count_err = complete_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 10),
        ProceduralFeedbackCompletionInput {
            job_id: claimed.job_id.clone(),
            lease_owner: "worker-comp".into(),
            lease_epoch: claimed.lease_epoch,
            operation_id: "op-comp-bad-count".into(),
            actor_subject_id: subject.into(),
            experience_mutations: Vec::new(),
            experience_preconditions: vec![source_pre.clone(), head_pre.clone()],
            applied_owner_bindings: Vec::new(),
            accepted_count: 0,
            partially_accepted_count: 0,
            method_dispositions: Vec::new(),
            deferred_count: 0,
            rejected_count: 0,
            changed_count: 0,
            reason_digest: reason_digest.clone(),
            completed_at: now + 10,
        },
    )
    .unwrap_err();
    assert!(matches!(bad_count_err, Error::InvalidInput { .. }));

    // Negative 3: wrong lease_owner fails Conflict.
    assert!(complete_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 10),
        ProceduralFeedbackCompletionInput {
            job_id: claimed.job_id.clone(),
            lease_owner: "other-worker".into(),
            lease_epoch: claimed.lease_epoch,
            operation_id: "op-comp-wrong-lease".into(),
            actor_subject_id: subject.into(),
            experience_mutations: Vec::new(),
            experience_preconditions: vec![source_pre.clone(), head_pre.clone()],
            applied_owner_bindings: Vec::new(),
            accepted_count: 0,
            partially_accepted_count: 0,
            method_dispositions: Vec::new(),
            deferred_count: 1,
            rejected_count: 0,
            changed_count: 0,
            reason_digest: reason_digest.clone(),
            completed_at: now + 10,
        },
    )
    .is_err());

    // Positive: atomic completion commits Succeeded job, ledger, scope index, and single receipt.
    let good_input = ProceduralFeedbackCompletionInput {
        job_id: claimed.job_id.clone(),
        lease_owner: "worker-comp".into(),
        lease_epoch: claimed.lease_epoch,
        operation_id: "op-comp-ok".into(),
        actor_subject_id: subject.into(),
        experience_mutations: Vec::new(),
        experience_preconditions: vec![source_pre.clone(), head_pre.clone()],
        applied_owner_bindings: Vec::new(),
        accepted_count: 1,
        partially_accepted_count: 0,
        method_dispositions: Vec::new(),
        deferred_count: 0,
        rejected_count: 0,
        changed_count: 0,
        reason_digest: reason_digest.clone(),
        completed_at: now + 10,
    };
    let outcome = complete_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 10),
        good_input.clone(),
    )
    .unwrap();
    let ProceduralFeedbackCompletionOutcome::Committed { job, receipt } = outcome else {
        panic!("expected Committed");
    };
    assert_eq!(job.status, ProceduralFeedbackJobStatusV1::Succeeded);
    assert_eq!(receipt.accepted_count, 1);

    // Verify durable scope index moved job to terminal & single receipt passes validation.
    storage
        .with_snapshot(|snap| {
            let stored_job = read_job_in_snapshot(snap, &job.job_id)?.expect("stored job");
            assert_eq!(stored_job, job);
            let idx =
                read_scope_index_in_snapshot(snap, &job.discovery_root_key)?.expect("scope index");
            assert!(idx.active_jobs.is_empty());
            assert_eq!(idx.recent_terminal_jobs.len(), 1);
            let ledger_val = snap
                .get_json(
                    super::PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                    &job.job_id,
                )?
                .expect("stored ledger");
            let ledger: ProceduralFeedbackApplicationLedgerV3 = super::decode(&ledger_val, "test")?;
            let rec_val = snap
                .get_json(
                    MEMORY_MUTATION_RECEIPT_NAMESPACE,
                    &receipt.mutation_receipt_key,
                )?
                .expect("single mutation receipt");
            let mut_receipt: MemoryMutationReceipt = super::decode(&rec_val, "test")?;
            validate_feedback_application_completion_single_receipt(&job, &ledger, &mut_receipt)?;

            // Negative single-receipt check: Noop effect must fail.
            let mut unchanged = mut_receipt.clone();
            unchanged.effect = MemoryMutationEffect::Noop;
            assert!(validate_feedback_application_completion_single_receipt(
                &job, &ledger, &unchanged
            )
            .is_err());
            Ok(())
        })
        .unwrap();

    // Response-loss replay returns Replayed with identical job & receipt.
    let replayed = complete_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 10),
        good_input.clone(),
    )
    .unwrap();
    assert!(matches!(
        replayed,
        ProceduralFeedbackCompletionOutcome::Replayed {
            job: ref rj,
            receipt: ref rr,
        } if rj == &job && rr == &receipt
    ));

    // Replay mismatch with different operation_id conflicts.
    let mut bad_op = good_input.clone();
    bad_op.operation_id = "op-comp-other".into();
    assert!(complete_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 10),
        bad_op,
    )
    .is_err());

    // Replay mismatch with different reason_digest conflicts.
    let mut bad_reason = good_input.clone();
    bad_reason.reason_digest = format!("sha256:{}", "9".repeat(64));
    assert!(complete_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 10),
        bad_reason,
    )
    .is_err());

    // Tampered committed_at_unix_secs on stored receipt must fail closed on early replay.
    let mut tampered_receipt: MemoryMutationReceipt = storage
        .with_snapshot(|snap| {
            let val = snap
                .get_json(
                    MEMORY_MUTATION_RECEIPT_NAMESPACE,
                    &receipt.mutation_receipt_key,
                )?
                .expect("receipt");
            super::decode(&val, "test")
        })
        .unwrap();
    tampered_receipt.committed_at_unix_secs += 1;
    let mut tamper_batch = WriteBatch::new("tamper-comp-receipt")
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    tamper_batch.mutations.push(put_json(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &receipt.mutation_receipt_key,
        encode(&tampered_receipt, "test").unwrap(),
    ));
    storage.commit(tamper_batch).unwrap();
    assert!(complete_procedural_feedback_job(
        storage,
        &scope,
        &budget_for(storage, now + 10),
        good_input,
    )
    .is_err());
}

#[test]
fn complete_procedural_feedback_job_commit_replay_and_fences() {
    #[cfg_attr(not(feature = "sqlite-store"), allow(unused_mut))]
    let mut backends: Vec<(MemoryStorage, Option<std::path::PathBuf>)> =
        vec![(open_in_memory(), None)];
    #[cfg(feature = "sqlite-store")]
    {
        let (strict, strict_dir) = open_sqlite_with_mode(
            "comp_strict",
            crate::storage::error::SqliteJournalMode::DeleteStrict,
        );
        backends.push((strict, Some(strict_dir)));
    }
    for (storage, dir) in backends {
        run_feedback_completion_on(&storage);
        drop(storage);
        if let Some(dir) = dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[test]
fn source_dependents_verify_all_roots_rejects_orphan_affected_root() {
    let storage = open_in_memory();
    let now = current_unix_secs();

    // Seed an existing receipt row AND a GovernedSource producer binding without a
    // PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE root.
    let existing_op = MemoryMutationOperationIdentity::new(
        "op-existing",
        "space-orphan",
        "subject-orphan",
        "subject-orphan",
        MemoryMutationOperationKind::ProceduralLearning,
    )
    .unwrap();
    let existing_receipt = MemoryMutationReceipt::new(
        existing_op.clone(),
        format!("sha256:{}", "1".repeat(64)),
        format!("sha256:{}", "2".repeat(64)),
        format!("sha256:{}", "3".repeat(64)),
        MemoryMutationEffect::Changed,
        1,
        now,
    )
    .unwrap();
    let orphan_owner =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "orphan-owner:1");
    let orphan_spec = ProceduralProducerSpecV1 {
        method_evaluators: Vec::new(),
        binding_id: "orphan-prod".into(),
        scope: ProceduralProducerScopeV1 {
            memory_space_id: "space-orphan".into(),
            mounted_subject_id: "subject-orphan".into(),
            channel_id: "cli".into(),
            chat_id: "chat-orphan".into(),
        },
        principal: ProceduralProducerPrincipalV1::LocalCapability {
            capability_id: "executor-orphan".into(),
        },
        source_authority: ProceduralProducerSourceAuthorityV1::GovernedSource {
            source_revision: GovernedOwnerRevisionRef::try_new(orphan_owner, 1).unwrap(),
        },
        claims: ProceduralProducerClaimsV1 {
            method_learning_materials: false,
            method_adoptions: false,
            method_task_evaluations: false,
            execution_facts: false,
            method_declarations: true,
            usage_feedback: false,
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
        source_config_ref: "orphan-config".into(),
    };
    let orphan_prod_op = MemoryMutationOperationIdentity::new(
        "op-orphan-prod",
        "space-orphan",
        "subject-orphan",
        "governor-a",
        MemoryMutationOperationKind::ProceduralProducerControl,
    )
    .unwrap();
    let orphan_binding = ProceduralProducerBindingV1::build(
        orphan_spec,
        ProceduralProducerStateV1::Active,
        orphan_prod_op,
        now,
        None,
    )
    .unwrap();
    let orphan_binding_key = orphan_binding.revision_ref().unwrap().material_key();
    let mut seed = WriteBatch::new("seed-orphan-verify-all-roots")
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    seed.mutations.push(put_json(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &existing_op.storage_key(),
        encode(&existing_receipt, "seed").unwrap(),
    ));
    seed.mutations.push(put_json(
        super::PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
        &orphan_binding_key,
        encode(&orphan_binding, "seed").unwrap(),
    ));
    storage.commit(seed).unwrap();

    // Deleting the existing receipt forces verify_all_roots = true; deleting the
    // GovernedSource producer binding puts (space-orphan, orphan-owner:1) into
    // affected_roots while PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE has no root.
    let mutations = vec![
        Mutation::DeleteJson {
            namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
            key: existing_op.storage_key(),
        },
        Mutation::DeleteJson {
            namespace: super::PROCEDURAL_PRODUCER_BINDING_NAMESPACE.to_string(),
            key: orphan_binding_key,
        },
    ];

    let err = storage
        .with_snapshot(|snap| validate_source_dependents_image_in_snapshot(snap, &mutations, None))
        .unwrap_err();
    assert!(
        matches!(err, Error::Config { .. }),
        "verify_all_roots must reject an affected (space, owner) missing its dependents root: {err:?}"
    );
}

#[test]
fn red_team_commit_validators_namespace_guard_and_identity_fences() {
    let storage = open_in_memory();
    let now = current_unix_secs();
    let space = "space-rt";
    let subject = "subject-rt";
    let channel = "cli";
    let chat = "chat-rt";
    let scope = scope_for(space, subject, channel, chat);

    let spec = sample_producer_spec(space, subject, channel, chat, "prod-rt");
    let prod_op = MemoryMutationOperationIdentity::new(
        "op-rt-prod",
        space,
        subject,
        "governor-a",
        MemoryMutationOperationKind::ProceduralProducerControl,
    )
    .unwrap();
    let (prod_binding, prod_receipt, _) = control_procedural_producer(
        &storage,
        &scope,
        &budget_for(&storage, now),
        prod_op,
        spec,
        ProceduralProducerStateV1::Active,
        None,
        now,
        &[],
    )
    .unwrap();
    let (header, evidence) = seed_settled_turn_header(
        &storage,
        space,
        subject,
        channel,
        chat,
        "conv-rt",
        "turn-rt-1",
        1,
        &prod_binding,
        now,
    );
    let (sem_job, proc_job) = build_jobs_for_turn(&header, &evidence, chat, now);
    ensure_post_turn_learning_intents(
        &storage,
        &scope,
        &budget_for(&storage, now),
        &sem_job,
        Some(&proc_job),
        now,
        &[],
    )
    .unwrap();
    let claimed = claim_procedural_feedback_job(
        &storage,
        &scope,
        &budget_for(&storage, now + 5),
        &proc_job.job_id,
        "worker-rt",
        now + 300,
        now + 5,
    )
    .unwrap();

    let source_key = TranscriptTurnHeader::storage_key_for(&header.key, subject, &header.turn_id);
    let source_pre = Precondition::JsonExact {
        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
        key: source_key,
        expected: encode(&header, "test").unwrap(),
    };
    let prod_head_key = prod_binding.spec.binding_key().unwrap();
    let head_val = storage
        .with_snapshot(|snap| {
            snap.get_json(PROCEDURAL_PRODUCER_HEAD_NAMESPACE, &prod_head_key)?
                .ok_or_else(|| Error::not_found("test", "producer head"))
        })
        .unwrap();
    let head_pre = Precondition::JsonExact {
        namespace: PROCEDURAL_PRODUCER_HEAD_NAMESPACE.to_string(),
        key: prod_head_key,
        expected: head_val,
    };
    let reason_digest = format!("sha256:{}", "8".repeat(64));

    // 1a) Namespace smuggling + DeleteJson rejected by complete_procedural_feedback_job.
    for smuggled in [
        put_json(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            "forged-key",
            serde_json::json!({"forged": true}),
        ),
        Mutation::DeleteJson {
            namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
            key: "mat-key".to_string(),
        },
    ] {
        let err = complete_procedural_feedback_job(
            &storage,
            &scope,
            &budget_for(&storage, now + 10),
            ProceduralFeedbackCompletionInput {
                job_id: claimed.job_id.clone(),
                lease_owner: "worker-rt".into(),
                lease_epoch: claimed.lease_epoch,
                operation_id: "op-rt-smuggle".into(),
                actor_subject_id: subject.into(),
                experience_mutations: vec![smuggled],
                experience_preconditions: vec![source_pre.clone(), head_pre.clone()],
                applied_owner_bindings: Vec::new(),
                accepted_count: 1,
                partially_accepted_count: 0,
                method_dispositions: Vec::new(),
                deferred_count: 0,
                rejected_count: 0,
                changed_count: 0,
                reason_digest: reason_digest.clone(),
                completed_at: now + 10,
            },
        )
        .unwrap_err();
        assert!(
            matches!(err, Error::InvalidInput { .. }),
            "smuggled namespace/delete must fail InvalidInput: {err:?}"
        );
    }

    // 1b) Orphan AgentToolExperience material (missing HEAD and SCOPE_MANIFEST) rejected by post-image validator.
    let exec_refs = evidence
        .execution_contributions_for_job(&claimed)
        .unwrap()
        .into_iter()
        .map(|fact| fact.reference().unwrap())
        .collect::<Vec<_>>();
    let orphan_material = AgentToolExperienceRevisionMaterialV4::build(
        space,
        AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: subject.into(),
        },
        "registry-a",
        AgentToolRegistryScope::Global,
        "tool-a",
        "schema-v1",
        1,
        AgentToolExperienceBodyV1::Execution {
            counts: bm_core::memory::ToolExecutionCountsV1 {
                succeeded: 1,
                ..Default::default()
            },
            contributions: exec_refs,
        },
        AgentToolExperienceStatus::Candidate,
        MemoryPrivacyClass::SharedWithSubject,
        now,
        now + 10,
        None,
    )
    .unwrap();
    let orphan_err = complete_procedural_feedback_job(
        &storage,
        &scope,
        &budget_for(&storage, now + 10),
        ProceduralFeedbackCompletionInput {
            job_id: claimed.job_id.clone(),
            lease_owner: "worker-rt".into(),
            lease_epoch: claimed.lease_epoch,
            operation_id: "op-rt-orphan-mat".into(),
            actor_subject_id: subject.into(),
            experience_mutations: vec![put_json(
                AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                &orphan_material.physical_key,
                encode(&orphan_material, "test").unwrap(),
            )],
            experience_preconditions: vec![source_pre.clone(), head_pre.clone()],
            applied_owner_bindings: vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                owner_revision: orphan_material.owner_revision_ref(),
                content_digest: orphan_material.content_digest.clone(),
            }],
            accepted_count: 1,
            partially_accepted_count: 0,
            method_dispositions: Vec::new(),
            deferred_count: 0,
            rejected_count: 0,
            changed_count: 1,
            reason_digest: reason_digest.clone(),
            completed_at: now + 10,
        },
    )
    .unwrap_err();
    assert!(
        matches!(
            orphan_err,
            Error::Config {
                stage: "agent_tool_experience_store_post_image" | "agent_tool_experience_transition",
                ..
            }
        ),
        "orphan material without head/manifest must fail commit post-image validation: {orphan_err:?}"
    );

    // 1c) Valid (material, head, scope_manifest) bundle with head CAS only (omitting manifest &
    // material CAS) must be rejected by exact CAS guard to prevent concurrent manifest clobbering.
    let exp_head = bm_core::skills::AgentToolExperienceOwnerHeadV3::build(
        space,
        AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: subject.into(),
        },
        orphan_material.owner_ref.clone(),
        1,
        vec![
            bm_core::skills::AgentToolExperienceRetainedRevisionDigestV3::from_material(
                &orphan_material,
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let exp_manifest = bm_core::skills::AgentToolExperienceScopeManifestV1::build(
        1,
        space,
        AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: subject.into(),
        },
        vec![bm_core::skills::AgentToolExperienceHeadBindingV1::from_head(&exp_head).unwrap()],
        16,
    )
    .unwrap();
    let missing_manifest_cas_err = complete_procedural_feedback_job(
        &storage,
        &scope,
        &budget_for(&storage, now + 10),
        ProceduralFeedbackCompletionInput {
            job_id: claimed.job_id.clone(),
            lease_owner: "worker-rt".into(),
            lease_epoch: claimed.lease_epoch,
            operation_id: "op-rt-missing-manifest-cas".into(),
            actor_subject_id: subject.into(),
            experience_mutations: vec![
                put_json(
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                    &orphan_material.physical_key,
                    encode(&orphan_material, "test").unwrap(),
                ),
                put_json(
                    super::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                    &exp_head.physical_key,
                    encode(&exp_head, "test").unwrap(),
                ),
                put_json(
                    super::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                    &exp_manifest.physical_key,
                    encode(&exp_manifest, "test").unwrap(),
                ),
            ],
            experience_preconditions: vec![
                source_pre,
                head_pre,
                Precondition::JsonAbsent {
                    namespace: super::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.to_string(),
                    key: exp_head.physical_key,
                },
            ],
            applied_owner_bindings: vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                owner_revision: orphan_material.owner_revision_ref(),
                content_digest: orphan_material.content_digest,
            }],
            accepted_count: 1,
            partially_accepted_count: 0,
            method_dispositions: Vec::new(),
            deferred_count: 0,
            rejected_count: 0,
            changed_count: 1,
            reason_digest,
            completed_at: now + 10,
        },
    )
    .unwrap_err();
    assert!(
        matches!(
            missing_manifest_cas_err,
            Error::Config {
                stage: "agent_tool_experience_transition",
                ..
            }
        ),
        "missing manifest/material CAS must fail commit transition validation: {missing_manifest_cas_err:?}"
    );

    // 3) resume_reconciliation_capacity rejects mismatched operation_id, wrong kind, and cross-scope identity.
    for bad_identity in [
        MemoryMutationOperationIdentity::new(
            "op-different",
            space,
            subject,
            subject,
            MemoryMutationOperationKind::ProceduralLearning,
        )
        .unwrap(),
        MemoryMutationOperationIdentity::new(
            "op-resume-req",
            space,
            subject,
            subject,
            MemoryMutationOperationKind::ProceduralLifecycle,
        )
        .unwrap(),
        MemoryMutationOperationIdentity::new(
            "op-resume-req",
            "other-space",
            subject,
            subject,
            MemoryMutationOperationKind::ProceduralLearning,
        )
        .unwrap(),
        MemoryMutationOperationIdentity::new(
            "op-resume-req",
            space,
            "other-subject",
            subject,
            MemoryMutationOperationKind::ProceduralLearning,
        )
        .unwrap(),
    ] {
        let err = resume_reconciliation_capacity(
            &storage,
            &scope,
            &budget_for(&storage, now + 10),
            bad_identity,
            MemoryProceduralReconciliationResumeRequest {
                operation_id: "op-resume-req".into(),
                job_id: "job-rt".into(),
                expected_state_revision: 1,
            },
            now + 10,
        )
        .unwrap_err();
        assert!(
            matches!(err, Error::InvalidInput { .. }),
            "mismatched resume identity must fail InvalidInput: {err:?}"
        );
    }

    // 4) Tampered business_result on stored producer receipt fails closed in validate_producer_operation_proof.
    let mut bad_prod_receipt = prod_receipt;
    bad_prod_receipt.business_result = Some(MemoryMutationBusinessResult::VisualWithdrawal {
        owner_effect_digest: format!("sha256:{}", "f".repeat(64)),
        deleted: true,
        redacted_turns: 1,
    });
    let mut tamper = WriteBatch::new("tamper-prod-receipt")
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    tamper.mutations.push(put_json(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &bad_prod_receipt.identity.storage_key(),
        encode(&bad_prod_receipt, "test").unwrap(),
    ));
    storage.commit(tamper).unwrap();
    let prod_err = storage
        .with_snapshot(|snap| {
            super::producer::read_authorized_procedural_evidence_in_snapshot(
                snap,
                &evidence,
                &prod_binding.spec.scope,
            )
            .map(|_| ())
        })
        .unwrap_err();
    assert!(
        matches!(
            prod_err,
            Error::Config {
                stage: "memory_write_transaction_repair_required",
                ref message,
            } if message == "mutation_business_result_mismatch"
        ),
        "tampered producer receipt business_result must fail closed: {prod_err:?}"
    );
}

#[test]
fn red_team_reconciliation_page_rejects_smuggled_namespace_and_bad_skill_successor() {
    use bm_core::skills::{
        RuntimeSkillApplicability, RuntimeSkillCapabilityAffinity, RuntimeSkillCreationRef,
        RuntimeSkillEvidenceBinding, RuntimeSkillEvidenceKind, RuntimeSkillFailureMode,
        RuntimeSkillIntrinsicContract, RuntimeSkillLifecycle, RuntimeSkillOwnerBinding,
        RuntimeSkillOwnerRecord, RuntimeSkillOwningScope, RuntimeSkillProceduralContent,
        RuntimeSkillProjectionPolicy, RuntimeSkillScopeManifest, RuntimeSkillTrigger,
        RuntimeSkillTriggerKind, RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
    };

    let storage = open_in_memory();
    let now = current_unix_secs();
    let space = "space-rt-rec";
    let subject = "subject-rt-rec";
    let channel = "cli";
    let chat = "chat-rt-rec";
    let scope = scope_for(space, subject, channel, chat);

    let spec = sample_producer_spec(space, subject, channel, chat, "prod-rt-rec");
    let prod_op = MemoryMutationOperationIdentity::new(
        "op-rt-rec-prod",
        space,
        subject,
        "governor-a",
        MemoryMutationOperationKind::ProceduralProducerControl,
    )
    .unwrap();
    let (prod_binding, _, _) = control_procedural_producer(
        &storage,
        &scope,
        &budget_for(&storage, now),
        prod_op,
        spec,
        ProceduralProducerStateV1::Active,
        None,
        now,
        &[],
    )
    .unwrap();
    let (header, evidence) = seed_settled_turn_header(
        &storage,
        space,
        subject,
        channel,
        chat,
        "conv-rt-rec",
        "turn-rt-rec-1",
        1,
        &prod_binding,
        now,
    );
    let (sem_job, proc_job) = build_jobs_for_turn(&header, &evidence, chat, now);
    ensure_post_turn_learning_intents(
        &storage,
        &scope,
        &budget_for(&storage, now),
        &sem_job,
        Some(&proc_job),
        now,
        &[],
    )
    .unwrap();

    // Seed an existing RuntimeSkillOwnerRecord + RuntimeSkillScopeManifest for this subject.
    let rs_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: subject.into(),
    };
    let build_skill = |procedure: &str| {
        RuntimeSkillOwnerRecord::build(
            space,
            rs_scope.clone(),
            RuntimeSkillCreationRef::GovernedCandidate {
                candidate_id: "cand-rt".into(),
                candidate_digest: format!("sha256:{}", "6".repeat(64)),
            },
            1,
            RuntimeSkillIntrinsicContract {
                schema_version: RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
                applicability: RuntimeSkillApplicability::Global,
                triggers: vec![RuntimeSkillTrigger {
                    kind: RuntimeSkillTriggerKind::QueryIntent,
                    canonical_ref: "skill-rt".into(),
                }],
                constraints: Vec::new(),
                premises: Vec::new(),
                failure_modes: vec![RuntimeSkillFailureMode::ExecutionFailed],
                evidence_bindings: vec![RuntimeSkillEvidenceBinding {
                    kind: RuntimeSkillEvidenceKind::GovernedEvidence,
                    safe_ref: "skill-rt".into(),
                    source_digest: format!("sha256:{}", "7".repeat(64)),
                }],
                projection_policy: RuntimeSkillProjectionPolicy {
                    privacy_class: MemoryPrivacyClass::SharedWithSubject,
                    model_projection_allowed: true,
                    require_all_mandatory_premises: true,
                },
                capability_affinities: vec![RuntimeSkillCapabilityAffinity::ProceduralRecall],
            },
            RuntimeSkillProceduralContent {
                title: "rt-skill".into(),
                topic: "ops".into(),
                summary: "summary".into(),
                procedure: procedure.into(),
            },
            RuntimeSkillLifecycle::created(now).unwrap(),
            MemoryPrivacyClass::SharedWithSubject,
        )
        .unwrap()
    };
    let skill_before = build_skill("step 1");
    let binding_before = RuntimeSkillOwnerBinding::from_record(&skill_before).unwrap();
    let manifest_before =
        RuntimeSkillScopeManifest::build(1, space, rs_scope.clone(), vec![binding_before], 16)
            .unwrap();
    let mut seed_rs = WriteBatch::new("seed-rt-skill");
    seed_rs.mutations.push(put_json(
        super::RUNTIME_SKILL_RECORD_NAMESPACE,
        &skill_before.physical_key,
        encode(&skill_before, "seed").unwrap(),
    ));
    seed_rs.mutations.push(put_json(
        super::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        &manifest_before.physical_key,
        encode(&manifest_before, "seed").unwrap(),
    ));
    storage.commit(seed_rs).unwrap();

    // Trigger transcript withdrawal to spawn a real reconciliation job.
    let mut withdrawn = header.clone();
    withdrawn.lifecycle_state = TranscriptLifecycleState::RawDeleted;
    withdrawn.updated_at = now + 1;
    let source_key = TranscriptTurnHeader::storage_key_for(&header.key, subject, &header.turn_id);
    let mut wbatch = WriteBatch::new("tx-rt-rec-withdraw");
    wbatch.preconditions.push(Precondition::JsonExact {
        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
        key: source_key.clone(),
        expected: encode(&header, "test").unwrap(),
    });
    wbatch.mutations.push(put_json(
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        &source_key,
        encode(&withdrawn, "test").unwrap(),
    ));
    let lifecycle_op = MemoryMutationOperationIdentity::new(
        "op-rt-rec-withdraw",
        space,
        subject,
        subject,
        MemoryMutationOperationKind::ProceduralLifecycle,
    )
    .unwrap();
    let capacity = storage.capacity();
    let planned = storage
        .with_snapshot(|snap| {
            plan_transcript_control_in_snapshot(
                snap,
                &scope,
                &mut wbatch,
                Some(&lifecycle_op),
                now + 1,
                capacity,
            )?;
            Ok(wbatch)
        })
        .unwrap();
    storage.commit(planned).unwrap();

    let root_key = ProceduralSubjectScopeV1 {
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
    }
    .root_key()
    .unwrap();
    let root = storage
        .with_snapshot(|snap| read_required_subject_root_in_snapshot(snap, &root_key, "test"))
        .unwrap();
    let rec_job_id = root.retained_work.last().unwrap().job_id.clone();
    let claimed = claim_procedural_feedback_job(
        &storage,
        &scope,
        &budget_for(&storage, now + 5),
        &rec_job_id,
        "worker-rt-rec",
        now + 300,
        now + 5,
    )
    .unwrap();
    let ProceduralLearningWorkV1::Reconcile { source } = &claimed.work else {
        panic!("expected Reconcile job");
    };
    let pins_before = ProceduralReconciliationManifestPinsV1 {
        agent_tool: ProceduralReconciliationManifestPinV1::Absent,
        runtime_skill: ProceduralReconciliationManifestPinV1::Present {
            revision: manifest_before.revision,
            bindings_digest: manifest_before.bindings_digest.clone(),
        },
    };

    // 1) Smuggled namespace and DeleteJson rejected by commit_reconciliation_page.
    let mut cp_smuggle =
        ProceduralReconciliationCheckpointV1::begin(source, &root, pins_before.clone(), now + 6)
            .unwrap();
    cp_smuggle.page_number = 1;
    cp_smuggle.cursor = ProceduralReconciliationCursorV1::RuntimeSkill { after: None };
    cp_smuggle.content_digest = cp_smuggle.canonical_digest().unwrap();
    for bad_mut in [
        put_json(
            PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
            "forged-head",
            serde_json::json!({"forged": true}),
        ),
        Mutation::DeleteJson {
            namespace: super::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
            key: skill_before.physical_key.clone(),
        },
    ] {
        let err = commit_reconciliation_page(
            &storage,
            &scope,
            &budget_for(&storage, now + 6),
            ProceduralReconciliationPageInput {
                claimed_job: claimed.clone(),
                lease_owner: "worker-rt-rec".into(),
                actor_subject_id: subject.into(),
                checkpoint: cp_smuggle.clone(),
                mutations: vec![bad_mut],
                preconditions: Vec::new(),
                action: ProceduralReconciliationPageAction::Advance,
                now: now + 6,
            },
        )
        .unwrap_err();
        assert!(
            matches!(err, Error::InvalidInput { .. }),
            "commit_reconciliation_page must reject smuggled namespace/delete: {err:?}"
        );
    }

    // 2) Illegal in-place RuntimeSkillOwnerRecord update (same owner_revision=1 with altered
    // procedure) is rejected by validate_runtime_skill_owner_post_image_in_snapshot.
    let skill_forged = build_skill("forged in-place procedure");
    let binding_forged = RuntimeSkillOwnerBinding::from_record(&skill_forged).unwrap();
    let manifest_forged =
        RuntimeSkillScopeManifest::build(2, space, rs_scope, vec![binding_forged.clone()], 16)
            .unwrap();
    let mut cp_forged =
        ProceduralReconciliationCheckpointV1::begin(source, &root, pins_before, now + 6).unwrap();
    cp_forged.page_number = 1;
    cp_forged.cursor = ProceduralReconciliationCursorV1::Complete;
    cp_forged.current_manifests = ProceduralReconciliationManifestPinsV1 {
        agent_tool: ProceduralReconciliationManifestPinV1::Absent,
        runtime_skill: ProceduralReconciliationManifestPinV1::Present {
            revision: manifest_forged.revision,
            bindings_digest: manifest_forged.bindings_digest.clone(),
        },
    };
    cp_forged
        .verified_owners
        .push(ProceduralReconciliationOwnerProofV1 {
            withdrawn_task_refs: Vec::new(),
            binding: ProceduralAppliedOwnerBindingV1::RuntimeSkill {
                binding: binding_forged,
            },
            disposition: ProceduralReconciliationReadDispositionV1::Visible,
        });
    cp_forged.content_digest = cp_forged.canonical_digest().unwrap();

    let forged_err = commit_reconciliation_page(
        &storage,
        &scope,
        &budget_for(&storage, now + 6),
        ProceduralReconciliationPageInput {
            claimed_job: claimed,
            lease_owner: "worker-rt-rec".into(),
            actor_subject_id: subject.into(),
            checkpoint: cp_forged,
            mutations: vec![
                put_json(
                    super::RUNTIME_SKILL_RECORD_NAMESPACE,
                    &skill_forged.physical_key,
                    encode(&skill_forged, "test").unwrap(),
                ),
                put_json(
                    super::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                    &manifest_forged.physical_key,
                    encode(&manifest_forged, "test").unwrap(),
                ),
            ],
            preconditions: vec![Precondition::JsonExact {
                namespace: super::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                key: skill_before.physical_key.clone(),
                expected: encode(&skill_before, "test").unwrap(),
            }],
            action: ProceduralReconciliationPageAction::Advance,
            now: now + 6,
        },
    )
    .unwrap_err();
    assert!(
        matches!(
            forged_err,
            Error::InvalidInput {
                stage: "runtime_skill_owner_transition",
                ..
            }
        ),
        "illegal in-place RuntimeSkill update must fail post-image successor validation: {forged_err:?}"
    );
}

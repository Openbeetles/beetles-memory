//! Unit, cross-backend (InMemory, SQLite WAL, SQLite `DeleteStrict`), withdrawal
//! cascade, prior-erasure proof, and `ProceduralDomainVerifier` fault-injection
//! tests for Stage S-2c-2b-2b.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::{RuntimeBudgetReport, TranscriptGovernanceBudget};
use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    canonical_recall_evidence_group, canonical_turn_learning_digest,
    governed_evidence_document_content_digest, plan_governed_evidence_document_upsert,
    post_turn_governance_turn_header_digest, subject_working_continuity_key,
    validate_governed_evidence_document, AdmittedAgentToolEvidenceV1, CanonicalTurnDelta,
    ContinuityPulseKind, ConversationKey, ConversationScope, EpisodicContinuityPulseV1,
    EvidenceDocumentScope, GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentPlan,
    GovernedEvidenceDocumentSourceKind, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    GovernedOwnerRevisionRef, IngressKind, MemoryEvidenceAuthority,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryMutationReceipt,
    MemoryPrivacyClass, MemoryTurnDeliveryStatus, MemoryTurnProtocol, MemoryTurnSource,
    PostTurnGovernanceBindingSnapshotV1, PostTurnGovernanceDecisionDispositionV1,
    PostTurnGovernanceDecisionSummaryV1, PostTurnGovernanceExecutionBindingV1,
    PostTurnGovernanceIdentityV2, PostTurnGovernanceJob, PostTurnGovernanceJobRefV2,
    PostTurnGovernanceJobStatusV2, PostTurnGovernanceMethodApplicationV1,
    PostTurnGovernancePrivacyAuthorityV1, PostTurnGovernanceProviderProtocolV1,
    PostTurnGovernanceReceiptV4, PostTurnGovernanceScopeIndexV4, PostTurnLearningEvidenceV3,
    ProceduralAppliedOwnerBindingV1, ProceduralFeedbackAuthorityV2, ProceduralFeedbackIdentityV1,
    ProceduralFeedbackJobRefV2, ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2,
    ProceduralFeedbackScopeIndexV2, ProceduralProducerBindingV1, ProceduralProducerClaimsV1,
    ProceduralProducerPrincipalV1, ProceduralProducerScopeV1, ProceduralProducerSourceAuthorityV1,
    ProceduralProducerSpecV1, ProceduralProducerStateV1, ProceduralProducerToolV1,
    ProceduralSourceSensitivity, ProceduralSubjectScopeV1, SubjectWorkingContinuityV1,
    ToolExecutionCountsV1, ToolExecutionFactV1, ToolExecutionOutcome, ToolObservationDigest,
    TranscriptAppendIntent, TranscriptInputMessage, TranscriptLifecycleRequest,
    TranscriptLifecycleTransition, TranscriptTurnHeader, TranscriptTurnRecord,
    MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS, MEMORY_MUTATION_RECEIPT_NAMESPACE,
    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE, POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
    SUBJECT_WORKING_CONTINUITY_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_scope_manifest_key, canonical_runtime_skill_owner_id,
    runtime_skill_scope_manifest_key, AgentToolExperienceBodyV1, AgentToolExperienceHeadBindingV1,
    AgentToolExperienceHeadStateV3, AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceRetainedRevisionDigestV3,
    AgentToolExperienceRevisionMaterialV4, AgentToolExperienceScopeManifestV1,
    AgentToolExperienceSourceJobRefV1, AgentToolExperienceStatus, AgentToolRegistryRef,
    AgentToolRegistryScope, RuntimeSkillApplicability, RuntimeSkillCapabilityAffinity,
    RuntimeSkillCreationRef, RuntimeSkillEvidenceBinding, RuntimeSkillEvidenceKind,
    RuntimeSkillFailureMode, RuntimeSkillIntrinsicContract, RuntimeSkillLifecycle,
    RuntimeSkillLifecycleState, RuntimeSkillOwnerBinding, RuntimeSkillOwnerRecord,
    RuntimeSkillOwningScope, RuntimeSkillProceduralContent, RuntimeSkillProjectionPolicy,
    RuntimeSkillScopeManifest, RuntimeSkillTrigger, RuntimeSkillTriggerKind,
    RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
use crate::runtime::transcript_store::lifecycle::TranscriptLifecycleHooks;
use crate::runtime::transcript_store::TranscriptStore;
use crate::storage::backend::{DomainMaintenanceHook, StorageSnapshot};
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;

use super::completion::{
    complete_procedural_feedback_job, ProceduralFeedbackCompletionInput,
    ProceduralFeedbackCompletionOutcome,
};
use super::job_lifecycle::{
    claim_procedural_feedback_job, ensure_post_turn_learning_intents,
    reconcile_procedural_feedback_intents,
};
use super::producer::{control_procedural_producer, read_verified_producer_in_snapshot};
use super::runtime_skill_withdrawal::plan_runtime_skill_source_withdrawal_in_snapshot;
use super::source_dependents::append_source_dependents_in_snapshot;
use super::source_withdrawal::plan_transcript_learning_lifecycle_in_snapshot;
use super::verify::{validate_subject_learning_graph_in_snapshot, ProceduralDomainVerifier};
use super::{
    current_unix_secs, decode, encode, put_json, ProceduralStore,
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
    PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE, PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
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
) -> (MemoryStorage, StoreBackendConfig, std::path::PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "bm_proc_s2c2b2b_{label}_{}_{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("proc.sqlite3");
    let cfg = StoreBackendConfig::sqlite(&db, crate::runtime::test_host_profile())
        .unwrap()
        .with_sqlite_journal_mode(mode);
    let storage = MemoryStorage::open(cfg.clone()).unwrap();
    (storage, cfg, dir)
}

fn scope_for(space: &str, subject: &str, channel: &str, chat: &str) -> StoreEventScope {
    StoreEventScope::new(subject, "owner", channel, chat)
        .with_memory_space(space)
        .with_subject(subject)
}

fn budget_for(storage: &MemoryStorage, now: u64) -> RuntimeBudgetReport {
    storage.runtime_budget(now)
}

fn tool_ref() -> ProceduralProducerToolV1 {
    ProceduralProducerToolV1 {
        registry_ref: AgentToolRegistryRef {
            registry_id: "registry:test".into(),
            fingerprint: "registry-fingerprint:test".into(),
            scope: AgentToolRegistryScope::Global,
        },
        tool_id: "tool:test".into(),
        schema_fingerprint: "schema:test".into(),
    }
}

fn producer_spec(
    space: &str,
    subject: &str,
    channel: &str,
    chat: &str,
) -> ProceduralProducerSpecV1 {
    ProceduralProducerSpecV1 {
        method_evaluators: Vec::new(),
        binding_id: "source:test".into(),
        scope: ProceduralProducerScopeV1 {
            memory_space_id: space.into(),
            mounted_subject_id: subject.into(),
            channel_id: channel.into(),
            chat_id: chat.into(),
        },
        principal: ProceduralProducerPrincipalV1::LocalCapability {
            capability_id: "executor:test".into(),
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
        tools: vec![tool_ref()],
        source_config_ref: "synthetic:test".into(),
    }
}

fn make_evidence(
    space: &str,
    subject: &str,
    channel: &str,
    chat: &str,
    conv_id: &str,
    turn_id: &str,
    binding: &ProceduralProducerBindingV1,
    now: u64,
) -> (CanonicalTurnDelta, PostTurnLearningEvidenceV3) {
    let delta = CanonicalTurnDelta {
        turn_id: turn_id.into(),
        conversation: ConversationScope {
            channel: channel.into(),
            chat_id: chat.into(),
            conversation_id: Some(conv_id.into()),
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
        input_messages: vec![TranscriptInputMessage::user("synthetic source")],
        assistant_messages: vec![bm_core::memory::TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("synthetic result"),
        )],
        tool_observations: vec![ToolObservationDigest {
            observation_id: "observation:test".into(),
            call_id: "call:test".into(),
            tool_name: "tool:test".into(),
            summary: "synthetic completed operation".into(),
            external_content: false,
        }],
        external_content_used: false,
        candidate_ids: vec![],
    };
    let tool = tool_ref();
    let mut evidence = PostTurnLearningEvidenceV3 {
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: Some(format!("sha256:{}", "a".repeat(64))),
        schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        conversation_id: conv_id.into(),
        turn_id: turn_id.into(),
        canonical_turn_digest: canonical_turn_learning_digest(&delta).unwrap(),
        tool_call_count: 1,
        selection_receipt: None,
        runtime_skill_feedback: vec![],
        agent_skill_feedback: vec![],
        task_learning_feedback: vec![],
        agent_tool_feedback: vec![AdmittedAgentToolEvidenceV1 {
            registry_ref: tool.registry_ref,
            tool_id: tool.tool_id,
            schema_fingerprint: tool.schema_fingerprint,
            execution_facts: vec![ToolExecutionFactV1 {
                observation_id: "observation:test".into(),
                call_id: "call:test".into(),
                outcome: ToolExecutionOutcome::Succeeded,
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                started_at: Some(now),
                completed_at: Some(now),
            }],
            method_evidence: vec![],
            submitted_method_count: 0,
            rejected_methods: vec![],
        }],
        authority: ProceduralFeedbackAuthorityV2::Producer {
            producer_revision: binding.revision_ref().unwrap(),
            source_authority: binding.spec.source_authority.clone(),
            confirmation: None,
        },
        learning_evidence_digest: String::new(),
    };
    evidence.learning_evidence_digest = evidence.canonical_digest().unwrap();
    (delta, evidence)
}

fn make_execution_experience(
    space: &str,
    subject: &str,
    job: &ProceduralFeedbackJobV2,
    evidence: &PostTurnLearningEvidenceV3,
    now: u64,
) -> (
    AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceScopeManifestV1,
    GovernedMemoryOwnerRef,
) {
    let tool = tool_ref();
    let owning_scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: subject.into(),
    };
    let contributions = evidence.execution_contributions_for_job(job).unwrap();
    let refs = contributions
        .iter()
        .map(|c| c.reference().unwrap())
        .collect::<Vec<_>>();
    let body = AgentToolExperienceBodyV1::Execution {
        counts: ToolExecutionCountsV1 {
            succeeded: refs.len() as u64,
            failed: 0,
            rejected: 0,
            not_executed: 0,
            cancelled: 0,
            partial: 0,
            unknown: 0,
        },
        contributions: refs,
    };
    let material = AgentToolExperienceRevisionMaterialV4::build(
        space,
        owning_scope.clone(),
        &tool.registry_ref.registry_id,
        tool.registry_ref.scope,
        &tool.tool_id,
        &tool.schema_fingerprint,
        1,
        body,
        AgentToolExperienceStatus::Active,
        MemoryPrivacyClass::SharedWithSubject,
        now,
        now,
        None,
    )
    .unwrap();
    let owner_ref = material.owner_ref.clone();
    let retained = AgentToolExperienceRetainedRevisionDigestV3::from_material(&material).unwrap();
    let head = AgentToolExperienceOwnerHeadV3::build(
        space,
        owning_scope.clone(),
        owner_ref.clone(),
        1,
        vec![retained],
    )
    .unwrap();
    let manifest = AgentToolExperienceScopeManifestV1::build(
        1,
        space,
        owning_scope,
        vec![AgentToolExperienceHeadBindingV1::from_head(&head).unwrap()],
        64,
    )
    .unwrap();
    (material, head, manifest, owner_ref)
}

fn make_runtime_skill(
    space: &str,
    subject: &str,
    creation_ref: RuntimeSkillCreationRef,
    evidence_bindings: Vec<RuntimeSkillEvidenceBinding>,
    state: RuntimeSkillLifecycleState,
    now: u64,
) -> RuntimeSkillOwnerRecord {
    let owning_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: subject.into(),
    };
    let mut lifecycle = RuntimeSkillLifecycle::created(now).unwrap();
    lifecycle.state = state;
    let bindings = if evidence_bindings.is_empty() {
        vec![RuntimeSkillEvidenceBinding {
            kind: RuntimeSkillEvidenceKind::GovernedEvidence,
            safe_ref: "skill:default".into(),
            source_digest: format!("sha256:{}", "7".repeat(64)),
        }]
    } else {
        evidence_bindings
    };
    RuntimeSkillOwnerRecord::build(
        space,
        owning_scope,
        creation_ref,
        1,
        RuntimeSkillIntrinsicContract {
            schema_version: RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
            applicability: RuntimeSkillApplicability::Global,
            triggers: vec![RuntimeSkillTrigger {
                kind: RuntimeSkillTriggerKind::QueryIntent,
                canonical_ref: "skill-tool-test".into(),
            }],
            constraints: Vec::new(),
            premises: Vec::new(),
            failure_modes: vec![RuntimeSkillFailureMode::ExecutionFailed],
            evidence_bindings: bindings,
            projection_policy: RuntimeSkillProjectionPolicy {
                privacy_class: MemoryPrivacyClass::SharedWithSubject,
                model_projection_allowed: true,
                require_all_mandatory_premises: true,
            },
            capability_affinities: vec![RuntimeSkillCapabilityAffinity::ProceduralRecall],
        },
        RuntimeSkillProceduralContent {
            title: "Recovered tool:test procedure".into(),
            topic: "ops".into(),
            summary: "Use verified parameter ordering".into(),
            procedure: "Validate inputs then invoke tool:test".into(),
        },
        lifecycle,
        MemoryPrivacyClass::SharedWithSubject,
    )
    .unwrap()
}

fn commit_raw_puts(storage: &MemoryStorage, tx_id: &str, puts: Vec<(&str, String, Value)>) {
    let mut batch = WriteBatch::new(tx_id)
        .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
    for (ns, key, value) in puts {
        batch.mutations.push(put_json(ns, &key, value));
    }
    storage.commit(batch).unwrap();
}

struct ProceduralLifecycleTestHooks {
    scope: StoreEventScope,
    budget: RuntimeBudgetReport,
}

impl TranscriptLifecycleHooks for ProceduralLifecycleTestHooks {
    fn plan_cross_plane_withdrawal(
        &self,
        snap: &dyn StorageSnapshot,
        request: &TranscriptLifecycleRequest,
        _mounted_subject_id: &str,
        changed_records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        _changed_headers: &[(
            bm_core::memory::TranscriptTurnHeader,
            bm_core::memory::TranscriptTurnHeader,
        )],
        _operation: &bm_core::memory::MemoryMutationOperationIdentity,
        batch: &mut crate::storage::types::WriteBatch,
    ) -> Result<()> {
        let delta = plan_transcript_learning_lifecycle_in_snapshot(
            snap,
            &self.scope,
            &self.budget,
            changed_records,
            request.transition,
            request.requested_at,
        )?;
        crate::runtime::soul_store::withdrawal::merge_json_preconditions(
            &mut batch.preconditions,
            delta.preconditions,
        )?;
        batch.mutations.extend(delta.mutations);
        if delta.privilege != crate::storage::types::WritePrivilege::Standard {
            batch.privilege = delta.privilege;
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn seed_transcript_turn_via_store(
    storage: &MemoryStorage,
    space: &str,
    subject: &str,
    channel: &str,
    conv_id: &str,
    turn_id: &str,
    delta: &CanonicalTurnDelta,
    evidence: PostTurnLearningEvidenceV3,
    now: u64,
) -> (ConversationKey, TranscriptTurnHeader) {
    let proof = super::feedback_core_tests::build_test_producer_intake_proof(
        storage, space, &evidence, now,
    );
    let conv_key = ConversationKey::new(space, channel, conv_id).unwrap();
    let record = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &conv_key,
        1,
        delta,
        Vec::new(),
        Some(evidence),
        now,
    )
    .unwrap();
    let ts = TranscriptStore::new(storage.clone()).unwrap();
    ts.append_authorized_transcript_intake_atomic(
        &TranscriptAppendIntent {
            record,
            conversation_alias: None,
        },
        None,
        proof.as_ref(),
        Vec::new(),
        None,
    )
    .unwrap();
    let header_key = TranscriptTurnHeader::storage_key_for(&conv_key, subject, turn_id);
    let header: TranscriptTurnHeader = storage
        .with_snapshot(|snap| {
            let raw = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &header_key)?
                .unwrap();
            decode(&raw, "test")
        })
        .unwrap();
    (conv_key, header)
}

#[test]
fn v06_v07_v08_source_withdrawal_isolates_subjects_covers_multi_chat_and_skips_256_terminal_jobs() {
    let storage = open_in_memory();
    let now = current_unix_secs();
    let budget = budget_for(&storage, now);
    let space = "space:test";
    let subject = "subject:test";
    let channel = "channel:test";

    let swc_key = subject_working_continuity_key(space, subject);
    let swc = SubjectWorkingContinuityV1 {
        schema_version: bm_core::memory::SUBJECT_WORKING_CONTINUITY_SCHEMA_VERSION,
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        updated_at: now,
        pulses: vec![
            EpisodicContinuityPulseV1 {
                pulse_id: "ep:1".into(),
                kind: ContinuityPulseKind::UserExchange,
                source_channel_id: channel.into(),
                source_conversation_id: "conversation:test".into(),
                source_turn_id: "turn:other-visual".into(),
                source_sequence: 1,
                actor_speaker_id: Some("user".into()),
                relationship_id: None,
                observed_at: now,
                situation_gist: "withdrawn pulse".into(),
                outcome_or_commitment: "none".into(),
            },
            EpisodicContinuityPulseV1 {
                pulse_id: "ep:2".into(),
                kind: ContinuityPulseKind::UserExchange,
                source_channel_id: channel.into(),
                source_conversation_id: "conversation:test".into(),
                source_turn_id: "turn:keep".into(),
                source_sequence: 2,
                actor_speaker_id: Some("user".into()),
                relationship_id: None,
                observed_at: now,
                situation_gist: "retained pulse".into(),
                outcome_or_commitment: "kept".into(),
            },
        ],
    };

    // V-07: Active semantic & procedural jobs in `chat:other-visual` (differs from stale scope.chat_id).
    let sem_id = PostTurnGovernanceIdentityV2::new(
        space,
        subject,
        channel,
        "chat:other-visual",
        "conversation:test",
        "turn:other-visual",
    )
    .unwrap();
    let sem_job = PostTurnGovernanceJob::pending(
        sem_id.clone(),
        1,
        format!("sha256:{}", "1".repeat(64)),
        format!("sha256:{}", "2".repeat(64)),
        PostTurnGovernanceExecutionBindingV1::Unbound,
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest: format!("sha256:{}", "3".repeat(64)),
        },
        vec!["c1".into()],
        0,
        3,
        now,
    )
    .unwrap();
    let mut sem_idx = PostTurnGovernanceScopeIndexV4::empty(&sem_id, now);
    sem_idx
        .active_jobs
        .push(PostTurnGovernanceJobRefV2::from_job(&sem_job));

    let proc_id = ProceduralFeedbackIdentityV1::new(
        space,
        subject,
        channel,
        "chat:other-visual",
        "conversation:test",
        "turn:other-visual",
    )
    .unwrap();
    let proc_job = ProceduralFeedbackJobV2::pending(
        proc_id,
        1,
        format!("sha256:{}", "4".repeat(64)),
        format!("sha256:{}", "5".repeat(64)),
        1,
        3,
        now,
    )
    .unwrap();
    let proc_scope = ProceduralProducerScopeV1 {
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        channel_id: channel.into(),
        chat_id: "chat:other-visual".into(),
    };
    let mut proc_idx = ProceduralFeedbackScopeIndexV2::empty(&proc_scope, now).unwrap();
    proc_idx
        .active_jobs
        .push(ProceduralFeedbackJobRefV2::from_job(&proc_job));
    // V-08: Fill 256 recent_terminal_jobs pointing to non-existent job keys.
    for i in 0..MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS {
        let mut t_ref = ProceduralFeedbackJobRefV2::from_job(&proc_job);
        t_ref.job_id = format!("procedural_feedback_job:sha256:{i:064x}");
        t_ref.status = ProceduralFeedbackJobStatusV1::Cancelled;
        proc_idx.recent_terminal_jobs.push(t_ref);
    }
    proc_idx.validate().unwrap();

    // V-06: Foreign subject indexes with broken/missing job refs; reading them would fail.
    let foreign_sem_id = PostTurnGovernanceIdentityV2::new(
        space,
        "subject:foreign-b",
        channel,
        "chat:other-visual",
        "conversation:test",
        "turn:other-visual",
    )
    .unwrap();
    let mut foreign_sem_idx = PostTurnGovernanceScopeIndexV4::empty(&foreign_sem_id, now);
    let mut dangling_sem_ref = PostTurnGovernanceJobRefV2::from_job(&sem_job);
    dangling_sem_ref.job_id = format!("post_turn_governance_job:sha256:{}", "f".repeat(64));
    dangling_sem_ref
        .job_key
        .clone_from(&dangling_sem_ref.job_id);
    foreign_sem_idx.active_jobs.push(dangling_sem_ref);

    let foreign_proc_scope = ProceduralProducerScopeV1 {
        memory_space_id: space.into(),
        mounted_subject_id: "subject:foreign-b".into(),
        channel_id: channel.into(),
        chat_id: "chat:other-visual".into(),
    };
    let mut foreign_proc_idx =
        ProceduralFeedbackScopeIndexV2::empty(&foreign_proc_scope, now).unwrap();
    let mut dangling_proc_ref = ProceduralFeedbackJobRefV2::from_job(&proc_job);
    dangling_proc_ref.job_id = format!("procedural_feedback_job:sha256:{}", "e".repeat(64));
    foreign_proc_idx.active_jobs.push(dangling_proc_ref);

    commit_raw_puts(
        &storage,
        "seed-v06-v07-v08",
        vec![
            (
                SUBJECT_WORKING_CONTINUITY_NAMESPACE,
                swc_key.clone(),
                encode(&swc, "test").unwrap(),
            ),
            (
                POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                sem_job.job_id.clone(),
                encode(&sem_job, "test").unwrap(),
            ),
            (
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                sem_idx.scope_index_key.clone(),
                encode(&sem_idx, "test").unwrap(),
            ),
            (
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                proc_job.job_id.clone(),
                encode(&proc_job, "test").unwrap(),
            ),
            (
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                proc_idx.scope_index_key.clone(),
                encode(&proc_idx, "test").unwrap(),
            ),
            (
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                foreign_sem_idx.scope_index_key.clone(),
                encode(&foreign_sem_idx, "test").unwrap(),
            ),
            (
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                foreign_proc_idx.scope_index_key.clone(),
                encode(&foreign_proc_idx, "test").unwrap(),
            ),
        ],
    );

    let conv_key = ConversationKey::new(space, channel, "conversation:test").unwrap();
    let delta = CanonicalTurnDelta {
        turn_id: "turn:other-visual".into(),
        conversation: ConversationScope {
            channel: channel.into(),
            chat_id: "chat:other-visual".into(),
            conversation_id: Some("conversation:test".into()),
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
        input_messages: vec![TranscriptInputMessage::user("hi")],
        assistant_messages: vec![bm_core::memory::TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("ok"),
        )],
        tool_observations: vec![],
        external_content_used: false,
        candidate_ids: vec![],
    };
    let record = TranscriptTurnRecord::from_delta(&conv_key, 1, &delta, vec![], now).unwrap();
    let stale_scope = scope_for(space, subject, channel, "chat:stale-unrelated");

    // Archive and Restore must be noops.
    for noop_transition in [
        TranscriptLifecycleTransition::Archive,
        TranscriptLifecycleTransition::Restore,
    ] {
        let delta = storage
            .with_snapshot(|snap| {
                plan_transcript_learning_lifecycle_in_snapshot(
                    snap,
                    &stale_scope,
                    &budget,
                    &[(record.clone(), record.clone())],
                    noop_transition,
                    0,
                )
            })
            .unwrap();
        assert!(delta.mutations.is_empty());
        assert!(delta.preconditions.is_empty());
    }

    // DeleteRaw with stale scope.chat_id and rolled-back clock (0).
    let delta = storage
        .with_snapshot(|snap| {
            plan_transcript_learning_lifecycle_in_snapshot(
                snap,
                &stale_scope,
                &budget,
                &[(record.clone(), record.clone())],
                TranscriptLifecycleTransition::DeleteRaw,
                0,
            )
        })
        .expect("withdrawal must isolate foreign subjects, skip 256 terminal jobs, survive clock rollback");

    let updated_swc: SubjectWorkingContinuityV1 = delta
        .mutations
        .iter()
        .find_map(|m| match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == SUBJECT_WORKING_CONTINUITY_NAMESPACE && key == &swc_key => {
                Some(decode(value, "test").unwrap())
            }
            _ => None,
        })
        .expect("working continuity turn must be withdrawn");
    assert_eq!(updated_swc.pulses.len(), 1);
    assert_eq!(updated_swc.pulses[0].source_turn_id, "turn:keep");

    let cancelled_sem: PostTurnGovernanceJob = delta
        .mutations
        .iter()
        .find_map(|m| match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == POST_TURN_GOVERNANCE_JOB_NAMESPACE && key == &sem_job.job_id => {
                Some(decode(value, "test").unwrap())
            }
            _ => None,
        })
        .expect("semantic job in other chat must be cancelled");
    assert_eq!(
        cancelled_sem.status,
        PostTurnGovernanceJobStatusV2::Cancelled
    );
    assert_eq!(cancelled_sem.updated_at, now);

    let cancelled_proc: ProceduralFeedbackJobV2 = delta
        .mutations
        .iter()
        .find_map(|m| match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == PROCEDURAL_FEEDBACK_JOB_NAMESPACE && key == &proc_job.job_id => {
                Some(decode(value, "test").unwrap())
            }
            _ => None,
        })
        .expect("procedural job in other chat must be cancelled");
    assert_eq!(
        cancelled_proc.status,
        ProceduralFeedbackJobStatusV1::Cancelled
    );
    assert_eq!(cancelled_proc.updated_at, now);
}

#[test]
fn transcript_lifecycle_mask_and_delete_raw_cascade_via_transcript_store_hooks_and_revoked_source_fence(
) {
    let now = current_unix_secs();
    let space = "space:test";
    let subject = "subject:test";
    let channel = "channel:test";
    let chat = "chat:test";
    let conv_id = "conversation:test";
    let turn_id = "turn:test";

    #[cfg(feature = "sqlite-store")]
    let mut dirs = Vec::new();
    #[cfg_attr(not(feature = "sqlite-store"), allow(unused_mut))]
    let mut backends: Vec<(&'static str, MemoryStorage, Option<StoreBackendConfig>)> =
        vec![("in_memory", open_in_memory(), None)];
    #[cfg(feature = "sqlite-store")]
    {
        let (wal, wal_cfg, wal_dir) = open_sqlite_with_mode(
            "wal_withdraw",
            crate::storage::error::SqliteJournalMode::Wal,
        );
        dirs.push(wal_dir);
        backends.push(("sqlite_wal", wal, Some(wal_cfg)));
        let (strict, strict_cfg, strict_dir) = open_sqlite_with_mode(
            "strict_withdraw",
            crate::storage::error::SqliteJournalMode::DeleteStrict,
        );
        dirs.push(strict_dir);
        backends.push(("sqlite_delete_strict", strict, Some(strict_cfg)));
    }

    for (label, storage, sqlite_cfg) in backends {
        let budget = budget_for(&storage, now);
        let scope = scope_for(space, subject, channel, chat);
        let proc_store = ProceduralStore::new(storage.clone());
        proc_store
            .prepare_procedural_selection_authority(space, now, &budget)
            .unwrap();

        let (binding, _, _) = control_procedural_producer(
            &storage,
            &scope,
            &budget,
            MemoryMutationOperationIdentity::new(
                "register-prod",
                space,
                subject,
                "governor:test",
                MemoryMutationOperationKind::ProceduralProducerControl,
            )
            .unwrap(),
            producer_spec(space, subject, channel, chat),
            ProceduralProducerStateV1::Active,
            None,
            now,
            &[],
        )
        .unwrap();

        let (delta, evidence) = make_evidence(
            space, subject, channel, chat, conv_id, turn_id, &binding, now,
        );
        let (conv_key, header) = seed_transcript_turn_via_store(
            &storage,
            space,
            subject,
            channel,
            conv_id,
            turn_id,
            &delta,
            evidence.clone(),
            now,
        );
        let turn_digest = post_turn_governance_turn_header_digest(&header).unwrap();

        let sem_id =
            PostTurnGovernanceIdentityV2::new(space, subject, channel, chat, conv_id, turn_id)
                .unwrap();
        let sem_job = PostTurnGovernanceJob::pending(
            sem_id,
            header.turn_seq,
            turn_digest.clone(),
            format!("sha256:{}", "b".repeat(64)),
            PostTurnGovernanceExecutionBindingV1::Unbound,
            PostTurnGovernancePrivacyAuthorityV1 {
                policy_schema_version: 1,
                exact_policy_digest: format!("sha256:{}", "c".repeat(64)),
            },
            vec![],
            0,
            3,
            now,
        )
        .unwrap();
        let proc_id =
            ProceduralFeedbackIdentityV1::new(space, subject, channel, chat, conv_id, turn_id)
                .unwrap();
        let proc_job = ProceduralFeedbackJobV2::pending(
            proc_id.clone(),
            header.turn_seq,
            turn_digest,
            evidence.learning_evidence_digest.clone(),
            1,
            3,
            now,
        )
        .unwrap();
        ensure_post_turn_learning_intents(
            &storage,
            &scope,
            &budget,
            &sem_job,
            Some(&proc_job),
            now,
            &[],
        )
        .unwrap();

        let claimed = claim_procedural_feedback_job(
            &storage,
            &scope,
            &budget,
            &proc_job.job_id,
            "worker:test",
            now + 60,
            now,
        )
        .unwrap();

        let (material, head, manifest, owner_ref) =
            make_execution_experience(space, subject, &proc_job, &evidence, now + 1);
        let prod_verified = storage
            .with_snapshot(|snap| {
                read_verified_producer_in_snapshot(snap, &binding.revision_ref().unwrap())
            })
            .unwrap();
        let header_key = TranscriptTurnHeader::storage_key_for(&conv_key, subject, turn_id);
        let exp_preconditions = vec![
            Precondition::JsonExact {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                key: header_key.clone(),
                expected: encode(&header, "test").unwrap(),
            },
            Precondition::JsonExact {
                namespace: PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
                key: prod_verified.head.binding_key.clone(),
                expected: encode(&prod_verified.head, "test").unwrap(),
            },
            Precondition::JsonAbsent {
                namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
                key: material.physical_key.clone(),
            },
            Precondition::JsonAbsent {
                namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
                key: head.physical_key.clone(),
            },
            Precondition::JsonAbsent {
                namespace: AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE.into(),
                key: manifest.physical_key.clone(),
            },
        ];
        let exp_mutations = vec![
            put_json(
                AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                &material.physical_key,
                encode(&material, "test").unwrap(),
            ),
            put_json(
                AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                &head.physical_key,
                encode(&head, "test").unwrap(),
            ),
            put_json(
                AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                &manifest.physical_key,
                encode(&manifest, "test").unwrap(),
            ),
        ];
        let outcome = complete_procedural_feedback_job(
            &storage,
            &scope,
            &budget,
            ProceduralFeedbackCompletionInput {
                job_id: proc_job.job_id.clone(),
                lease_owner: "worker:test".into(),
                lease_epoch: claimed.lease_epoch,
                operation_id: "complete-op:test".into(),
                actor_subject_id: subject.into(),
                experience_mutations: exp_mutations,
                experience_preconditions: exp_preconditions,
                applied_owner_bindings: vec![
                    ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                        owner_revision: GovernedOwnerRevisionRef::try_new(owner_ref.clone(), 1)
                            .unwrap(),
                        content_digest: material.content_digest.clone(),
                    },
                ],
                accepted_count: 1,
                partially_accepted_count: 0,
                method_dispositions: vec![],
                deferred_count: 0,
                rejected_count: 0,
                changed_count: 1,
                reason_digest: format!("sha256:{}", "d".repeat(64)),
                completed_at: now + 1,
            },
        )
        .unwrap();
        assert!(matches!(
            outcome,
            ProceduralFeedbackCompletionOutcome::Committed { .. }
        ));

        let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
        let pre_findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            pre_findings.is_empty(),
            "{label}: pre-withdrawal verifier findings: {pre_findings:?}"
        );
        if let Some(cfg) = sqlite_cfg.as_ref() {
            let live_report = storage.verify_sqlite(Some(&verifier)).unwrap();
            assert!(
                live_report.findings.is_empty(),
                "{label}: live verify failed"
            );
            let off_report = MemoryStorage::verify_sqlite_offline(cfg, Some(&verifier)).unwrap();
            assert!(
                off_report.findings.is_empty(),
                "{label}: offline verify failed"
            );
        }

        // Apply Mask via TranscriptStore with ProceduralLifecycleTestHooks.
        let ts = TranscriptStore::new(storage.clone()).unwrap();
        let t_budget = TranscriptGovernanceBudget::for_profile(ProfileId::DesktopMacosEmbeddedSdk);
        let hooks = ProceduralLifecycleTestHooks {
            scope: scope.clone(),
            budget: budget.clone(),
        };
        let mask_req = TranscriptLifecycleRequest {
            key: conv_key.clone(),
            turn_id: Some(turn_id.into()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "privacy mask".into(),
            requested_by: subject.into(),
            requested_at: now + 2,
        };
        let (mask_report, _, _, _) = ts
            .apply_scoped_transcript_lifecycle(subject, &mask_req, &t_budget, None, &hooks)
            .unwrap();
        assert_eq!(mask_report.affected_turns, 1, "{label}: mask affected");

        // Head tombstoned and raw material deleted; active semantic job cancelled.
        storage
            .with_snapshot(|snap| {
                let raw_head = snap
                    .get_json(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &head.physical_key)?
                    .unwrap();
                let after_head: AgentToolExperienceOwnerHeadV3 = decode(&raw_head, "test")?;
                assert_eq!(after_head.state, AgentToolExperienceHeadStateV3::Tombstoned);
                assert!(snap
                    .get_json(
                        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                        &material.physical_key
                    )?
                    .is_none());
                let raw_sem = snap
                    .get_json(POST_TURN_GOVERNANCE_JOB_NAMESPACE, &sem_job.job_id)?
                    .unwrap();
                let after_sem: PostTurnGovernanceJob = decode(&raw_sem, "test")?;
                assert_eq!(after_sem.status, PostTurnGovernanceJobStatusV2::Cancelled);
                Ok(())
            })
            .unwrap();

        // Duplicate Mask is a persistent noop.
        let before_retry = storage.export_snapshot().unwrap();
        let mut retry_mask = mask_req.clone();
        retry_mask.requested_at = now + 3;
        let (retry_report, _, _, _) = ts
            .apply_scoped_transcript_lifecycle(subject, &retry_mask, &t_budget, None, &hooks)
            .unwrap();
        assert_eq!(
            retry_report.affected_turns, 0,
            "{label}: duplicate mask noop"
        );
        assert_eq!(storage.export_snapshot().unwrap(), before_retry);

        // Revoked canonical turn cannot reconstruct a procedural feedback intent.
        let fresh_job = ProceduralFeedbackJobV2::pending(
            proc_id.clone(),
            header.turn_seq,
            post_turn_governance_turn_header_digest(&header).unwrap(),
            format!("sha256:{}", "9".repeat(64)),
            1,
            3,
            now + 4,
        )
        .unwrap();
        let err = reconcile_procedural_feedback_intents(
            &storage,
            &scope,
            &budget,
            &proc_id,
            &[fresh_job],
            header.turn_seq,
            turn_id,
            now + 4,
        )
        .expect_err("masked turn cannot reconstruct procedural intent");
        assert_eq!(err.stage(), "post_turn_learning_source_fence");

        // Verifier stays clean after Mask.
        let post_mask = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            post_mask.is_empty(),
            "{label}: post-mask verifier findings: {post_mask:?}"
        );

        // Apply DeleteRaw and verify clean again (live + offline SQLite).
        let del_req = TranscriptLifecycleRequest {
            key: conv_key.clone(),
            turn_id: Some(turn_id.into()),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "privacy erase".into(),
            requested_by: subject.into(),
            requested_at: now + 5,
        };
        let (del_report, _, _, _) = ts
            .apply_scoped_transcript_lifecycle(subject, &del_req, &t_budget, None, &hooks)
            .unwrap();
        assert_eq!(del_report.affected_turns, 1, "{label}: delete_raw affected");
        let post_del = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            post_del.is_empty(),
            "{label}: post-delete verifier findings: {post_del:?}"
        );
        if let Some(cfg) = sqlite_cfg.as_ref() {
            let live_report = storage.verify_sqlite(Some(&verifier)).unwrap();
            assert!(live_report.findings.is_empty(), "{label}: post-del live");
            let off_report = MemoryStorage::verify_sqlite_offline(cfg, Some(&verifier)).unwrap();
            assert!(off_report.findings.is_empty(), "{label}: post-del offline");
        }
    }

    #[cfg(feature = "sqlite-store")]
    for dir in dirs {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn runtime_skill_usage_only_is_retired_not_body_erased_on_delete_raw_and_sibling_manifest_retained()
{
    let storage = open_in_memory();
    let now = current_unix_secs();
    let budget = budget_for(&storage, now);
    let space = "space:test";
    let subject = "subject:test";
    let channel = "channel:test";
    let chat = "chat:test";
    let scope = scope_for(space, subject, channel, chat);
    let owning_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: subject.into(),
    };

    // Skill A: independently authored task skill that only received usage feedback.
    let skill_a = make_runtime_skill(
        space,
        subject,
        RuntimeSkillCreationRef::TaskLearningPromotion {
            learning_id: "learning-a".into(),
            learning_digest: format!("sha256:{}", "a".repeat(64)),
        },
        vec![],
        RuntimeSkillLifecycleState::Active,
        now,
    );
    // Skill B: unrelated sibling skill that must remain untouched.
    let skill_b = make_runtime_skill(
        space,
        subject,
        RuntimeSkillCreationRef::TaskLearningPromotion {
            learning_id: "learning-b".into(),
            learning_digest: format!("sha256:{}", "b".repeat(64)),
        },
        vec![],
        RuntimeSkillLifecycleState::Active,
        now,
    );
    // Skill C: promoted directly from an experience owner being withdrawn.
    let exp_owner = GovernedMemoryOwnerRef::new(
        GovernedMemoryOwnerPlane::AgentToolExperience,
        format!("agent_tool_experience:sha256:{}", "1".repeat(64)),
    );
    let skill_c = make_runtime_skill(
        space,
        subject,
        RuntimeSkillCreationRef::AgentToolExperiencePromotion {
            experience_owner_ref: exp_owner.clone(),
        },
        vec![RuntimeSkillEvidenceBinding {
            kind: RuntimeSkillEvidenceKind::ProceduralFeedbackSource,
            safe_ref: "job:src".into(),
            source_digest: format!("sha256:{}", "c".repeat(64)),
        }],
        RuntimeSkillLifecycleState::Active,
        now,
    );

    let manifest_key = runtime_skill_scope_manifest_key(space, &owning_scope).unwrap();
    let manifest_ab = RuntimeSkillScopeManifest::build(
        1,
        space,
        owning_scope.clone(),
        vec![
            RuntimeSkillOwnerBinding::from_record(&skill_a).unwrap(),
            RuntimeSkillOwnerBinding::from_record(&skill_b).unwrap(),
        ],
        64,
    )
    .unwrap();
    commit_raw_puts(
        &storage,
        "seed-usage-and-sibling",
        vec![
            (
                RUNTIME_SKILL_RECORD_NAMESPACE,
                skill_a.physical_key.clone(),
                encode(&skill_a, "test").unwrap(),
            ),
            (
                RUNTIME_SKILL_RECORD_NAMESPACE,
                skill_b.physical_key.clone(),
                encode(&skill_b, "test").unwrap(),
            ),
            (
                RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                manifest_key.clone(),
                encode(&manifest_ab, "test").unwrap(),
            ),
        ],
    );

    // DeleteRaw targeting only usage-applied skill_a must RETIRE (not DeleteJson) skill_a
    // and retain both skill_a and skill_b in the updated manifest.
    let mut owners = BTreeSet::new();
    owners.insert(skill_a.owner_ref.clone());
    let withdrawn_sources = BTreeMap::new();
    let (preconditions, mutations) = storage
        .with_snapshot(|snap| {
            let mut pre = Vec::new();
            let mut muts = Vec::new();
            plan_runtime_skill_source_withdrawal_in_snapshot(
                snap,
                &scope,
                &budget,
                &owners,
                &withdrawn_sources,
                true,
                now + 5,
                &mut pre,
                &mut muts,
            )?;
            Ok((pre, muts))
        })
        .unwrap();
    assert!(!preconditions.is_empty());
    assert!(
        !mutations
            .iter()
            .any(|m| matches!(m, Mutation::DeleteJson { key, .. } if key == &skill_a.physical_key)),
        "usage-only skill must NOT be body-deleted on DeleteRaw"
    );
    let retired_a: RuntimeSkillOwnerRecord = mutations
        .iter()
        .find_map(|m| match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == RUNTIME_SKILL_RECORD_NAMESPACE && key == &skill_a.physical_key => {
                Some(decode(value, "test").unwrap())
            }
            _ => None,
        })
        .expect("usage-only skill must be retired");
    assert_eq!(
        retired_a.lifecycle.state,
        RuntimeSkillLifecycleState::Retired
    );
    let next_manifest: RuntimeSkillScopeManifest = mutations
        .iter()
        .find_map(|m| match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE && key == &manifest_key => {
                Some(decode(value, "test").unwrap())
            }
            _ => None,
        })
        .expect("manifest must be updated, not deleted");
    assert_eq!(next_manifest.revision, 2);
    assert_eq!(next_manifest.owner_bindings.len(), 2);

    // Now test promoted Skill C + sibling Skill B: Mask retires C; DeleteRaw erases C while keeping B.
    let manifest_bc = RuntimeSkillScopeManifest::build(
        3,
        space,
        owning_scope.clone(),
        vec![
            RuntimeSkillOwnerBinding::from_record(&skill_b).unwrap(),
            RuntimeSkillOwnerBinding::from_record(&skill_c).unwrap(),
        ],
        64,
    )
    .unwrap();
    commit_raw_puts(
        &storage,
        "seed-promoted-and-sibling",
        vec![
            (
                RUNTIME_SKILL_RECORD_NAMESPACE,
                skill_c.physical_key.clone(),
                encode(&skill_c, "test").unwrap(),
            ),
            (
                RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                manifest_key.clone(),
                encode(&manifest_bc, "test").unwrap(),
            ),
        ],
    );

    let mut promo_owners = BTreeSet::new();
    promo_owners.insert(exp_owner);
    // Mask (erase_raw = false) retires Skill C while keeping its body.
    let (_, mask_muts) = storage
        .with_snapshot(|snap| {
            let mut pre = Vec::new();
            let mut muts = Vec::new();
            plan_runtime_skill_source_withdrawal_in_snapshot(
                snap,
                &scope,
                &budget,
                &promo_owners,
                &withdrawn_sources,
                false,
                now + 6,
                &mut pre,
                &mut muts,
            )?;
            Ok((pre, muts))
        })
        .unwrap();
    let retired_c: RuntimeSkillOwnerRecord = mask_muts
        .iter()
        .find_map(|m| match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == RUNTIME_SKILL_RECORD_NAMESPACE && key == &skill_c.physical_key => {
                Some(decode(value, "test").unwrap())
            }
            _ => None,
        })
        .expect("Mask must retire promoted skill");
    assert_eq!(
        retired_c.lifecycle.state,
        RuntimeSkillLifecycleState::Retired
    );

    // DeleteRaw (erase_raw = true) physically deletes Skill C and keeps Skill B in manifest.
    let (_, del_muts) = storage
        .with_snapshot(|snap| {
            let mut pre = Vec::new();
            let mut muts = Vec::new();
            plan_runtime_skill_source_withdrawal_in_snapshot(
                snap,
                &scope,
                &budget,
                &promo_owners,
                &withdrawn_sources,
                true,
                now + 7,
                &mut pre,
                &mut muts,
            )?;
            Ok((pre, muts))
        })
        .unwrap();
    assert!(del_muts.iter().any(|m| matches!(
        m,
        Mutation::DeleteJson { namespace, key }
            if namespace == RUNTIME_SKILL_RECORD_NAMESPACE && key == &skill_c.physical_key
    )));
    let kept_manifest: RuntimeSkillScopeManifest = del_muts
        .iter()
        .find_map(|m| match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE && key == &manifest_key => {
                Some(decode(value, "test").unwrap())
            }
            _ => None,
        })
        .expect("manifest must survive with sibling Skill B");
    assert_eq!(kept_manifest.owner_bindings.len(), 1);
    assert_eq!(kept_manifest.owner_bindings[0].owner_ref, skill_b.owner_ref);

    // When Skill C is the ONLY skill in the scope, DeleteRaw deletes the manifest too.
    let manifest_c_only = RuntimeSkillScopeManifest::build(
        4,
        space,
        owning_scope,
        vec![RuntimeSkillOwnerBinding::from_record(&skill_c).unwrap()],
        64,
    )
    .unwrap();
    commit_raw_puts(
        &storage,
        "seed-promoted-only",
        vec![(
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            manifest_key.clone(),
            encode(&manifest_c_only, "test").unwrap(),
        )],
    );
    let (_, del_only_muts) = storage
        .with_snapshot(|snap| {
            let mut pre = Vec::new();
            let mut muts = Vec::new();
            plan_runtime_skill_source_withdrawal_in_snapshot(
                snap,
                &scope,
                &budget,
                &promo_owners,
                &withdrawn_sources,
                true,
                now + 8,
                &mut pre,
                &mut muts,
            )?;
            Ok((pre, muts))
        })
        .unwrap();
    assert!(del_only_muts.iter().any(|m| matches!(
        m,
        Mutation::DeleteJson { namespace, key }
            if namespace == RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE && key == &manifest_key
    )));
}

#[test]
fn previously_erased_runtime_promotion_positive_procedural_and_semantic_and_negative_without_raw_delete(
) {
    let storage = open_in_memory();
    let now = current_unix_secs();
    let budget = budget_for(&storage, now);
    let space = "space:test";
    let subject = "subject:test";
    let channel = "channel:test";
    let chat = "chat:test";
    let conv_id = "conversation:test";
    let turn_id = "turn:erasure";
    let scope = scope_for(space, subject, channel, chat);

    let (binding, _, _) = control_procedural_producer(
        &storage,
        &scope,
        &budget,
        MemoryMutationOperationIdentity::new(
            "register-erasure-prod",
            space,
            subject,
            "governor:test",
            MemoryMutationOperationKind::ProceduralProducerControl,
        )
        .unwrap(),
        producer_spec(space, subject, channel, chat),
        ProceduralProducerStateV1::Active,
        None,
        now,
        &[],
    )
    .unwrap();
    let (delta, evidence) = make_evidence(
        space, subject, channel, chat, conv_id, turn_id, &binding, now,
    );
    let (conv_key, header) = seed_transcript_turn_via_store(
        &storage,
        space,
        subject,
        channel,
        conv_id,
        turn_id,
        &delta,
        evidence.clone(),
        now,
    );
    let turn_digest = post_turn_governance_turn_header_digest(&header).unwrap();

    // Complete a real procedural feedback job that creates an AgentToolExperience.
    let sem_id =
        PostTurnGovernanceIdentityV2::new(space, subject, channel, chat, conv_id, turn_id).unwrap();
    let sem_job_pending = PostTurnGovernanceJob::pending(
        sem_id.clone(),
        header.turn_seq,
        turn_digest.clone(),
        format!("sha256:{}", "b".repeat(64)),
        PostTurnGovernanceExecutionBindingV1::Unbound,
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest: format!("sha256:{}", "c".repeat(64)),
        },
        vec![],
        0,
        3,
        now,
    )
    .unwrap();
    let proc_id =
        ProceduralFeedbackIdentityV1::new(space, subject, channel, chat, conv_id, turn_id).unwrap();
    let proc_job = ProceduralFeedbackJobV2::pending(
        proc_id,
        header.turn_seq,
        turn_digest.clone(),
        evidence.learning_evidence_digest.clone(),
        1,
        3,
        now,
    )
    .unwrap();
    ensure_post_turn_learning_intents(
        &storage,
        &scope,
        &budget,
        &sem_job_pending,
        Some(&proc_job),
        now,
        &[],
    )
    .unwrap();
    let claimed = claim_procedural_feedback_job(
        &storage,
        &scope,
        &budget,
        &proc_job.job_id,
        "worker:erasure",
        now + 60,
        now,
    )
    .unwrap();
    let (material, head, manifest, exp_owner_ref) =
        make_execution_experience(space, subject, &proc_job, &evidence, now + 1);
    let prod_verified = storage
        .with_snapshot(|snap| {
            read_verified_producer_in_snapshot(snap, &binding.revision_ref().unwrap())
        })
        .unwrap();
    let header_key = TranscriptTurnHeader::storage_key_for(&conv_key, subject, turn_id);
    complete_procedural_feedback_job(
        &storage,
        &scope,
        &budget,
        ProceduralFeedbackCompletionInput {
            job_id: proc_job.job_id.clone(),
            lease_owner: "worker:erasure".into(),
            lease_epoch: claimed.lease_epoch,
            operation_id: "complete-erasure-op".into(),
            actor_subject_id: subject.into(),
            experience_mutations: vec![
                put_json(
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                    &material.physical_key,
                    encode(&material, "test").unwrap(),
                ),
                put_json(
                    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                    &head.physical_key,
                    encode(&head, "test").unwrap(),
                ),
                put_json(
                    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                    &manifest.physical_key,
                    encode(&manifest, "test").unwrap(),
                ),
            ],
            experience_preconditions: vec![
                Precondition::JsonExact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                    key: header_key.clone(),
                    expected: encode(&header, "test").unwrap(),
                },
                Precondition::JsonExact {
                    namespace: PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
                    key: prod_verified.head.binding_key.clone(),
                    expected: encode(&prod_verified.head, "test").unwrap(),
                },
                Precondition::JsonAbsent {
                    namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
                    key: material.physical_key.clone(),
                },
                Precondition::JsonAbsent {
                    namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
                    key: head.physical_key.clone(),
                },
                Precondition::JsonAbsent {
                    namespace: AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE.into(),
                    key: manifest.physical_key.clone(),
                },
            ],
            applied_owner_bindings: vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                owner_revision: GovernedOwnerRevisionRef::try_new(exp_owner_ref.clone(), 1)
                    .unwrap(),
                content_digest: material.content_digest.clone(),
            }],
            accepted_count: 1,
            partially_accepted_count: 0,
            method_dispositions: vec![],
            deferred_count: 0,
            rejected_count: 0,
            changed_count: 1,
            reason_digest: format!("sha256:{}", "d".repeat(64)),
            completed_at: now + 1,
        },
    )
    .unwrap();

    // RuntimeSkill owner derived from exp_owner_ref (absent from store & manifest).
    let rt_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: subject.into(),
    };
    let rt_owner_id = canonical_runtime_skill_owner_id(
        space,
        &rt_scope,
        &RuntimeSkillCreationRef::AgentToolExperiencePromotion {
            experience_owner_ref: exp_owner_ref.clone(),
        },
    )
    .unwrap();
    let rt_owner_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::RuntimeSkill, rt_owner_id);
    let mut owners = BTreeSet::new();
    owners.insert(rt_owner_ref.clone());
    let empty_sources = BTreeMap::new();

    // Negative 1: Head is still Active (not Tombstoned) -> fails closed!
    let err_active = storage
        .with_snapshot(|snap| {
            let mut pre = Vec::new();
            let mut muts = Vec::new();
            plan_runtime_skill_source_withdrawal_in_snapshot(
                snap,
                &scope,
                &budget,
                &owners,
                &empty_sources,
                true,
                now + 2,
                &mut pre,
                &mut muts,
            )
        })
        .expect_err("absent runtime skill with active head must fail closed");
    assert_eq!(
        err_active.stage(),
        "procedural_runtime_skill_source_withdrawal"
    );

    // Mask turn via TranscriptStore + ProceduralLifecycleTestHooks: tombstones head, deletes material,
    // and keeps transcript page index canonical while turn is only Masked (not RawDeleted).
    let ts = TranscriptStore::new(storage.clone()).unwrap();
    let t_budget = TranscriptGovernanceBudget::for_profile(ProfileId::DesktopMacosEmbeddedSdk);
    let mask_hooks = ProceduralLifecycleTestHooks {
        scope: scope.clone(),
        budget: budget.clone(),
    };
    ts.apply_scoped_transcript_lifecycle(
        subject,
        &TranscriptLifecycleRequest {
            key: conv_key.clone(),
            turn_id: Some(turn_id.into()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "canonical mask".into(),
            requested_by: subject.into(),
            requested_at: now + 2,
        },
        &t_budget,
        None,
        &mask_hooks,
    )
    .unwrap();
    let tombstone: AgentToolExperienceOwnerHeadV3 = storage
        .with_snapshot(|snap| {
            decode(
                &snap
                    .get_json(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &head.physical_key)?
                    .unwrap(),
                "test",
            )
        })
        .unwrap();
    assert_eq!(tombstone.state, AgentToolExperienceHeadStateV3::Tombstoned);

    // Negative 2: Turn is Masked (not RawDeleted) -> fails closed!
    let err_masked = storage
        .with_snapshot(|snap| {
            let mut pre = Vec::new();
            let mut muts = Vec::new();
            plan_runtime_skill_source_withdrawal_in_snapshot(
                snap,
                &scope,
                &budget,
                &owners,
                &empty_sources,
                true,
                now + 3,
                &mut pre,
                &mut muts,
            )
        })
        .expect_err("absent runtime skill with only Masked turn must fail closed");
    assert_eq!(
        err_masked.stage(),
        "procedural_runtime_skill_source_withdrawal"
    );

    // Flip turn to RawDeleted via TranscriptStore -> Positive Procedural erasure proof succeeds!
    ts.apply_scoped_transcript_lifecycle(
        subject,
        &TranscriptLifecycleRequest {
            key: conv_key.clone(),
            turn_id: Some(turn_id.into()),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "canonical erase".into(),
            requested_by: subject.into(),
            requested_at: now + 3,
        },
        &t_budget,
        None,
        &crate::runtime::transcript_store::lifecycle::NoopLifecycleHooks,
    )
    .unwrap();
    let pre = storage
        .with_snapshot(|snap| {
            let mut pre = Vec::new();
            let mut muts = Vec::new();
            plan_runtime_skill_source_withdrawal_in_snapshot(
                snap,
                &scope,
                &budget,
                &owners,
                &empty_sources,
                true,
                now + 4,
                &mut pre,
                &mut muts,
            )?;
            Ok(pre)
        })
        .expect("procedural RawDeleted erasure proof must succeed");
    assert!(
        pre.iter().any(|p| matches!(
            p,
            Precondition::JsonExact { namespace, key, .. }
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE && key == &header_key
        )),
        "erasure proof must CAS-fence the RawDeleted turn header"
    );

    // Negative 3: Tampered single MemoryMutationReceipt for the procedural job fails closed!
    let saved_job: ProceduralFeedbackJobV2 = storage
        .with_snapshot(|snap| {
            decode(
                &snap
                    .get_json(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &proc_job.job_id)?
                    .unwrap(),
                "test",
            )
        })
        .unwrap();
    let receipt_key = saved_job
        .receipt
        .as_ref()
        .unwrap()
        .mutation_receipt_key()
        .to_string();
    let mut tampered_receipt: MemoryMutationReceipt = storage
        .with_snapshot(|snap| {
            decode(
                &snap
                    .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &receipt_key)?
                    .unwrap(),
                "test",
            )
        })
        .unwrap();
    tampered_receipt.transaction_id = "tx-forged".into();
    commit_raw_puts(
        &storage,
        "tamper-erasure-receipt",
        vec![(
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
            receipt_key.clone(),
            encode(&tampered_receipt, "test").unwrap(),
        )],
    );
    let err_tampered = storage
        .with_snapshot(|snap| {
            let mut pre = Vec::new();
            let mut muts = Vec::new();
            plan_runtime_skill_source_withdrawal_in_snapshot(
                snap,
                &scope,
                &budget,
                &owners,
                &empty_sources,
                true,
                now + 5,
                &mut pre,
                &mut muts,
            )
        })
        .expect_err("tampered single receipt must reject erasure proof");
    assert_eq!(err_tampered.stage(), "memory_mutation_receipt");

    // Re-signed receipt with forged transaction_id passes validate_contract() but fails completion coupling.
    let resigned_forged = MemoryMutationReceipt::new(
        tampered_receipt.identity,
        tampered_receipt.intent_digest,
        tampered_receipt.effect_plan_digest,
        format!("sha256:{}", "f".repeat(64)),
        tampered_receipt.effect,
        tampered_receipt.changed_count as usize,
        tampered_receipt.committed_at_unix_secs,
    )
    .unwrap();
    commit_raw_puts(
        &storage,
        "tamper-resigned-erasure-receipt",
        vec![(
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
            receipt_key,
            encode(&resigned_forged, "test").unwrap(),
        )],
    );
    let err_resigned = storage
        .with_snapshot(|snap| {
            let mut pre = Vec::new();
            let mut muts = Vec::new();
            plan_runtime_skill_source_withdrawal_in_snapshot(
                snap,
                &scope,
                &budget,
                &owners,
                &empty_sources,
                true,
                now + 5,
                &mut pre,
                &mut muts,
            )
        })
        .expect_err("re-signed forged tx receipt must reject erasure proof");
    assert_eq!(
        err_resigned.stage(),
        "procedural_feedback_application_completion"
    );

    // Positive Semantic erasure proof: tombstone_source_jobs = [Semantic { job_id }].
    let bind_snap = PostTurnGovernanceBindingSnapshotV1::from_spec(
        bm_core::memory::GovernanceBindingSpecV1 {
            source_owner_id: "owner:sem".to_string(),
            source_config_id: "cfg:sem".to_string(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            endpoint: "https://example.invalid/v1".to_string(),
            model_id: "model-sem".to_string(),
            credential_reference: None,
            request_timeout_ms: 5000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
        },
        now,
    )
    .unwrap();
    let mut sem_succeeded = PostTurnGovernanceJob::pending(
        sem_id,
        header.turn_seq,
        turn_digest,
        format!("sha256:{}", "b".repeat(64)),
        PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id: bind_snap.binding_id.clone(),
            binding_revision: bind_snap.binding_revision,
        },
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest: format!("sha256:{}", "c".repeat(64)),
        },
        vec![],
        0,
        3,
        now,
    )
    .unwrap();
    let commitment = sem_succeeded
        .method_source_commitment_digest(&bind_snap)
        .unwrap();
    let sem_receipt = PostTurnGovernanceReceiptV4::new(
        &sem_succeeded.job_id,
        "sem-tx-1",
        format!("sha256:{}", "1".repeat(64)),
        format!("sha256:{}", "2".repeat(64)),
        now + 1,
        PostTurnGovernanceDecisionSummaryV1 {
            accepted_count: 1,
            rejected_count: 0,
            deferred_count: 0,
            disposition: PostTurnGovernanceDecisionDispositionV1::Accepted,
            plane_count: 1,
            plane_digest: format!("sha256:{}", "3".repeat(64)),
        },
        PostTurnGovernanceMethodApplicationV1::Applied {
            validity_epoch: 1,
            source_commitment_digest: commitment,
            owner_bindings: vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                owner_revision: GovernedOwnerRevisionRef::try_new(exp_owner_ref, 1).unwrap(),
                content_digest: material.content_digest,
            }],
        },
    )
    .unwrap();
    sem_succeeded.status = PostTurnGovernanceJobStatusV2::Succeeded;
    sem_succeeded.receipt = Some(sem_receipt);
    sem_succeeded.updated_at = now + 1;
    sem_succeeded.terminal_at = Some(now + 1);
    sem_succeeded.validate().unwrap();

    let mut sem_tombstone = tombstone;
    sem_tombstone.tombstone_source_jobs = vec![AgentToolExperienceSourceJobRefV1::Semantic {
        job_id: sem_succeeded.job_id.clone(),
    }];
    sem_tombstone.content_digest = sem_tombstone.canonical_content_digest().unwrap();
    let sem_manifest = AgentToolExperienceScopeManifestV1::build(
        3,
        space,
        AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: subject.into(),
        },
        vec![AgentToolExperienceHeadBindingV1::from_head(&sem_tombstone).unwrap()],
        64,
    )
    .unwrap();
    commit_raw_puts(
        &storage,
        "seed-semantic-erasure",
        vec![
            (
                POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
                format!("{}:{}", bind_snap.binding_id, bind_snap.binding_revision),
                encode(&bind_snap, "test").unwrap(),
            ),
            (
                POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                sem_succeeded.job_id.clone(),
                encode(&sem_succeeded, "test").unwrap(),
            ),
            (
                AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                sem_tombstone.physical_key.clone(),
                encode(&sem_tombstone, "test").unwrap(),
            ),
            (
                AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                sem_manifest.physical_key.clone(),
                encode(&sem_manifest, "test").unwrap(),
            ),
        ],
    );
    storage
        .with_snapshot(|snap| {
            let mut pre = Vec::new();
            let mut muts = Vec::new();
            plan_runtime_skill_source_withdrawal_in_snapshot(
                snap,
                &scope,
                &budget,
                &owners,
                &empty_sources,
                true,
                now + 6,
                &mut pre,
                &mut muts,
            )
        })
        .expect("semantic RawDeleted erasure proof must succeed");
}

fn seed_healthy_procedural_store(
    storage: &MemoryStorage,
    now: u64,
) -> (
    RuntimeBudgetReport,
    StoreEventScope,
    ProceduralProducerBindingV1,
    ProceduralFeedbackJobV2,
    AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceScopeManifestV1,
    GovernedMemoryOwnerRef,
    String,
) {
    let space = "space:verify";
    let subject = "subject:verify";
    let channel = "channel:verify";
    let chat = "chat:verify";
    let conv_id = "conversation:verify";
    let turn_id = "turn:verify";
    let budget = budget_for(storage, now);
    let scope = scope_for(space, subject, channel, chat);

    ProceduralStore::new(storage.clone())
        .prepare_procedural_selection_authority(space, now, &budget)
        .unwrap();

    // Seed a governed evidence document + its reverse source-dependents root.
    let source_locator = "file:///policy/doc-verify.md".to_string();
    let canonical_group = canonical_recall_evidence_group("group:doc-verify");
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        document_id: "doc:verify".into(),
        scope: EvidenceDocumentScope::SpaceShared,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::File,
        source_locator: source_locator.clone(),
        canonical_evidence_group: canonical_group.clone(),
        evidence_family_group: None,
        source_revision: 1,
        body: "Verified source payload".into(),
        chunks: Vec::new(),
        content_digest: governed_evidence_document_content_digest(
            &source_locator,
            &canonical_group,
            None,
            "Verified source payload",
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
    let mut doc_batch = WriteBatch::new("seed-doc-verify");
    doc_batch.mutations.push(put_json(
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        &doc.physical_key,
        encode(&doc, "test").unwrap(),
    ));
    storage
        .with_snapshot(|snap| {
            append_source_dependents_in_snapshot(
                snap,
                &scope,
                &mut doc_batch,
                None,
                now,
                crate::storage::config::StoreCapacityBudget::from_runtime_budget(
                    budget.store_budget,
                ),
            )
        })
        .unwrap();
    storage.commit(doc_batch).unwrap();

    let (binding, _, _) = control_procedural_producer(
        storage,
        &scope,
        &budget,
        MemoryMutationOperationIdentity::new(
            "verify-register-prod",
            space,
            subject,
            "governor:verify",
            MemoryMutationOperationKind::ProceduralProducerControl,
        )
        .unwrap(),
        producer_spec(space, subject, channel, chat),
        ProceduralProducerStateV1::Active,
        None,
        now,
        &[],
    )
    .unwrap();

    let (delta, evidence) = make_evidence(
        space, subject, channel, chat, conv_id, turn_id, &binding, now,
    );
    let (conv_key, header) = seed_transcript_turn_via_store(
        storage,
        space,
        subject,
        channel,
        conv_id,
        turn_id,
        &delta,
        evidence.clone(),
        now,
    );
    let turn_digest = post_turn_governance_turn_header_digest(&header).unwrap();
    let header_key = TranscriptTurnHeader::storage_key_for(&conv_key, subject, turn_id);

    let sem_id =
        PostTurnGovernanceIdentityV2::new(space, subject, channel, chat, conv_id, turn_id).unwrap();
    let sem_job = PostTurnGovernanceJob::pending(
        sem_id,
        header.turn_seq,
        turn_digest.clone(),
        format!("sha256:{}", "b".repeat(64)),
        PostTurnGovernanceExecutionBindingV1::Unbound,
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest: format!("sha256:{}", "c".repeat(64)),
        },
        vec![],
        0,
        3,
        now,
    )
    .unwrap();
    let proc_id =
        ProceduralFeedbackIdentityV1::new(space, subject, channel, chat, conv_id, turn_id).unwrap();
    let proc_job = ProceduralFeedbackJobV2::pending(
        proc_id,
        header.turn_seq,
        turn_digest,
        evidence.learning_evidence_digest.clone(),
        1,
        3,
        now,
    )
    .unwrap();
    ensure_post_turn_learning_intents(
        storage,
        &scope,
        &budget,
        &sem_job,
        Some(&proc_job),
        now,
        &[],
    )
    .unwrap();
    let claimed = claim_procedural_feedback_job(
        storage,
        &scope,
        &budget,
        &proc_job.job_id,
        "worker:verify",
        now + 60,
        now,
    )
    .unwrap();
    let (material, head, manifest, owner_ref) =
        make_execution_experience(space, subject, &proc_job, &evidence, now + 1);
    let prod_verified = storage
        .with_snapshot(|snap| {
            read_verified_producer_in_snapshot(snap, &binding.revision_ref().unwrap())
        })
        .unwrap();
    let completed = complete_procedural_feedback_job(
        storage,
        &scope,
        &budget,
        ProceduralFeedbackCompletionInput {
            job_id: proc_job.job_id.clone(),
            lease_owner: "worker:verify".into(),
            lease_epoch: claimed.lease_epoch,
            operation_id: "verify-complete-op".into(),
            actor_subject_id: subject.into(),
            experience_mutations: vec![
                put_json(
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                    &material.physical_key,
                    encode(&material, "test").unwrap(),
                ),
                put_json(
                    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                    &head.physical_key,
                    encode(&head, "test").unwrap(),
                ),
                put_json(
                    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                    &manifest.physical_key,
                    encode(&manifest, "test").unwrap(),
                ),
            ],
            experience_preconditions: vec![
                Precondition::JsonExact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                    key: header_key.clone(),
                    expected: encode(&header, "test").unwrap(),
                },
                Precondition::JsonExact {
                    namespace: PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
                    key: prod_verified.head.binding_key.clone(),
                    expected: encode(&prod_verified.head, "test").unwrap(),
                },
                Precondition::JsonAbsent {
                    namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
                    key: material.physical_key.clone(),
                },
                Precondition::JsonAbsent {
                    namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
                    key: head.physical_key.clone(),
                },
                Precondition::JsonAbsent {
                    namespace: AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE.into(),
                    key: manifest.physical_key.clone(),
                },
            ],
            applied_owner_bindings: vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                owner_revision: GovernedOwnerRevisionRef::try_new(owner_ref.clone(), 1).unwrap(),
                content_digest: material.content_digest.clone(),
            }],
            accepted_count: 1,
            partially_accepted_count: 0,
            method_dispositions: vec![],
            deferred_count: 0,
            rejected_count: 0,
            changed_count: 1,
            reason_digest: format!("sha256:{}", "d".repeat(64)),
            completed_at: now + 1,
        },
    )
    .unwrap();
    let final_job = match completed {
        ProceduralFeedbackCompletionOutcome::Committed { job, .. } => job,
        _ => panic!("expected committed"),
    };
    (
        budget, scope, binding, final_job, material, head, manifest, owner_ref, header_key,
    )
}

#[test]
fn procedural_domain_verifier_healthy_full_store_and_fault_injection_matrix() {
    let now = current_unix_secs();

    // 1. Healthy full store passes across InMemory, SQLite WAL, and SQLite DeleteStrict.
    #[cfg(feature = "sqlite-store")]
    let mut dirs = Vec::new();
    #[cfg_attr(not(feature = "sqlite-store"), allow(unused_mut))]
    let mut backends: Vec<(&'static str, MemoryStorage, Option<StoreBackendConfig>)> =
        vec![("in_memory", open_in_memory(), None)];
    #[cfg(feature = "sqlite-store")]
    {
        let (wal, wal_cfg, wal_dir) =
            open_sqlite_with_mode("wal_verify", crate::storage::error::SqliteJournalMode::Wal);
        dirs.push(wal_dir);
        backends.push(("sqlite_wal", wal, Some(wal_cfg)));
        let (strict, strict_cfg, strict_dir) = open_sqlite_with_mode(
            "strict_verify",
            crate::storage::error::SqliteJournalMode::DeleteStrict,
        );
        dirs.push(strict_dir);
        backends.push(("sqlite_delete_strict", strict, Some(strict_cfg)));
    }
    for (label, storage, sqlite_cfg) in backends {
        let (budget, _, _, _, _, _, _, _, _) = seed_healthy_procedural_store(&storage, now);
        let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
        let findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            findings.is_empty(),
            "{label}: unexpected findings {findings:?}"
        );
        if let Some(cfg) = sqlite_cfg.as_ref() {
            let live = storage.verify_sqlite(Some(&verifier)).unwrap();
            assert!(live.findings.is_empty(), "{label}: live verify findings");
            let off = MemoryStorage::verify_sqlite_offline(cfg, Some(&verifier)).unwrap();
            assert!(off.findings.is_empty(), "{label}: offline verify findings");
        }
    }
    #[cfg(feature = "sqlite-store")]
    for dir in dirs {
        let _ = std::fs::remove_dir_all(dir);
    }

    // 2. Fault 1: Missing/deleted producer MemoryMutationReceipt.
    {
        let storage = open_in_memory();
        let (budget, _, binding, _, _, _, _, _, _) = seed_healthy_procedural_store(&storage, now);
        let mut del = WriteBatch::new("fault-1-del-prod-receipt")
            .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper);
        del.mutations.push(Mutation::DeleteJson {
            namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
            key: binding.operation_identity.storage_key(),
        });
        storage.commit(del).unwrap();
        let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
        let findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            findings
                .iter()
                .any(|f| { f.namespace.as_deref() == Some(PROCEDURAL_FEEDBACK_JOB_NAMESPACE) }),
            "missing producer receipt must trigger learning graph finding: {findings:?}"
        );
    }

    // 3. Fault 2: Missing application ledger for succeeded feedback job.
    {
        let storage = open_in_memory();
        let (budget, _, _, job, _, _, _, _, _) = seed_healthy_procedural_store(&storage, now);
        let mut del = WriteBatch::new("fault-2-del-ledger");
        del.mutations.push(Mutation::DeleteJson {
            namespace: PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.into(),
            key: job.job_id.clone(),
        });
        storage.commit(del).unwrap();
        let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
        let findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            findings
                .iter()
                .any(|f| { f.namespace.as_deref() == Some(PROCEDURAL_FEEDBACK_JOB_NAMESPACE) }),
            "missing ledger for succeeded job must trigger finding: {findings:?}"
        );
    }

    // 4. Fault 3: Stray raw material retained for a Tombstoned AgentToolExperienceOwnerHeadV3.
    {
        let storage = open_in_memory();
        let (budget, _, _, _, material, head, _, _, _) =
            seed_healthy_procedural_store(&storage, now);
        let tombstone = head.tombstone_from_materials(&[material]).unwrap();
        let tomb_manifest = AgentToolExperienceScopeManifestV1::build(
            2,
            "space:verify",
            AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: "subject:verify".into(),
            },
            vec![AgentToolExperienceHeadBindingV1::from_head(&tombstone).unwrap()],
            64,
        )
        .unwrap();
        // Deliberately leave raw material in AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE!
        commit_raw_puts(
            &storage,
            "fault-3-stray-material",
            vec![
                (
                    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                    tombstone.physical_key.clone(),
                    encode(&tombstone, "test").unwrap(),
                ),
                (
                    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                    tomb_manifest.physical_key.clone(),
                    encode(&tomb_manifest, "test").unwrap(),
                ),
            ],
        );
        let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
        let findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            findings.iter().any(|f| {
                f.namespace.as_deref() == Some(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE)
            }) && findings.iter().any(|f| {
                f.namespace.as_deref() == Some(PROCEDURAL_FEEDBACK_JOB_NAMESPACE)
            }),
            "stray material under tombstoned head must fail both experience and learning graphs: {findings:?}"
        );
    }

    // 5. Fault 4: Forged RuntimeSkillUsageOutcomeSummary (including shared-program non-empty).
    {
        let storage = open_in_memory();
        let (budget, _, _, _, _, _, _, _, _) = seed_healthy_procedural_store(&storage, now);
        let mut forged = make_runtime_skill(
            "space:verify",
            "subject:verify",
            RuntimeSkillCreationRef::TaskLearningPromotion {
                learning_id: "forged-usage".into(),
                learning_digest: format!("sha256:{}", "7".repeat(64)),
            },
            vec![],
            RuntimeSkillLifecycleState::Active,
            now,
        );
        let fake_contrib = bm_core::memory::ProceduralContributionRefV1 {
            contribution_id: format!("sha256:{}", "e".repeat(64)),
            content_digest: format!("sha256:{}", "f".repeat(64)),
            source_job_id: "forged-missing-job".into(),
        };
        forged.lifecycle.usage_outcome.observation_count = 1;
        forged.lifecycle.usage_outcome.succeeded_count = 1;
        forged.lifecycle.usage_outcome.last_outcome =
            Some(bm_core::skills::RuntimeSkillUsageOutcome::Succeeded);
        forged.lifecycle.usage_outcome.last_outcome_at = Some(now);
        forged.lifecycle.usage_outcome.contributions = vec![fake_contrib.clone()];
        forged.lifecycle.usage_outcome.retained_contributions = vec![fake_contrib];
        forged.content_digest = forged.canonical_content_digest().unwrap();
        assert!(forged.validate_contract().accepted);
        let owning_scope = RuntimeSkillOwningScope::Subject {
            mounted_subject_id: "subject:verify".into(),
        };
        let manifest = RuntimeSkillScopeManifest::build(
            1,
            "space:verify",
            owning_scope.clone(),
            vec![RuntimeSkillOwnerBinding::from_record(&forged).unwrap()],
            64,
        )
        .unwrap();
        let manifest_key = runtime_skill_scope_manifest_key("space:verify", &owning_scope).unwrap();
        commit_raw_puts(
            &storage,
            "fault-4-forged-usage",
            vec![
                (
                    RUNTIME_SKILL_RECORD_NAMESPACE,
                    forged.physical_key.clone(),
                    encode(&forged, "test").unwrap(),
                ),
                (
                    RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                    manifest_key,
                    encode(&manifest, "test").unwrap(),
                ),
            ],
        );
        let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
        let findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            findings
                .iter()
                .any(|f| { f.namespace.as_deref() == Some(PROCEDURAL_FEEDBACK_JOB_NAMESPACE) }),
            "forged runtime skill usage summary must fail learning graph: {findings:?}"
        );
    }

    // 6. Fault 5: Active promoted RuntimeSkillOwnerRecord with missing/masked live canonical transcript.
    {
        let storage = open_in_memory();
        let (budget, _, _, job, _, _, _, owner_ref, header_key) =
            seed_healthy_procedural_store(&storage, now);
        let promoted = make_runtime_skill(
            "space:verify",
            "subject:verify",
            RuntimeSkillCreationRef::AgentToolExperiencePromotion {
                experience_owner_ref: owner_ref,
            },
            vec![RuntimeSkillEvidenceBinding {
                kind: RuntimeSkillEvidenceKind::ProceduralFeedbackSource,
                safe_ref: job.job_id.clone(),
                source_digest: job
                    .feedback_source()
                    .unwrap()
                    .learning_evidence_digest
                    .clone(),
            }],
            RuntimeSkillLifecycleState::Active,
            now + 2,
        );
        let owning_scope = RuntimeSkillOwningScope::Subject {
            mounted_subject_id: "subject:verify".into(),
        };
        let manifest = RuntimeSkillScopeManifest::build(
            1,
            "space:verify",
            owning_scope.clone(),
            vec![RuntimeSkillOwnerBinding::from_record(&promoted).unwrap()],
            64,
        )
        .unwrap();
        let manifest_key = runtime_skill_scope_manifest_key("space:verify", &owning_scope).unwrap();
        let mut batch = WriteBatch::new("fault-5-active-promoted-no-source");
        batch.mutations.push(put_json(
            RUNTIME_SKILL_RECORD_NAMESPACE,
            &promoted.physical_key,
            encode(&promoted, "test").unwrap(),
        ));
        batch.mutations.push(put_json(
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
            encode(&manifest, "test").unwrap(),
        ));
        batch.mutations.push(Mutation::DeleteJson {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
            key: header_key,
        });
        storage.commit(batch).unwrap();
        let err = storage
            .with_snapshot(|snap| validate_subject_learning_graph_in_snapshot(snap, "test"))
            .expect_err("active promoted runtime skill without creation/live source must fail");
        assert_eq!(err.stage(), "test");
        let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
        let findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            findings
                .iter()
                .any(|f| f.namespace.as_deref() == Some(PROCEDURAL_FEEDBACK_JOB_NAMESPACE)),
            "active promoted skill without live source must trigger verifier finding: {findings:?}"
        );
    }

    // 7. Fault 6: Tampered reconciliation checkpoint receipt fails verify_domain.
    {
        let storage = open_in_memory();
        let (budget, scope, binding, _, _, _, _, _, _) =
            seed_healthy_procedural_store(&storage, now);
        // Trigger a reconciliation job by revoking the producer.
        control_procedural_producer(
            &storage,
            &scope,
            &budget,
            MemoryMutationOperationIdentity::new(
                "verify-revoke-prod",
                "space:verify",
                "subject:verify",
                "governor:verify",
                MemoryMutationOperationKind::ProceduralProducerControl,
            )
            .unwrap(),
            producer_spec(
                "space:verify",
                "subject:verify",
                "channel:verify",
                "chat:verify",
            ),
            ProceduralProducerStateV1::Revoked,
            Some(binding.revision_ref().unwrap()),
            now + 2,
            &[],
        )
        .unwrap();
        let root_key = ProceduralSubjectScopeV1 {
            memory_space_id: "space:verify".into(),
            mounted_subject_id: "subject:verify".into(),
        }
        .root_key()
        .unwrap();
        let rec_job_id = storage
            .with_snapshot(|snap| {
                let raw = snap
                    .get_json(super::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &root_key)?
                    .unwrap();
                let root: bm_core::memory::ProceduralSubjectValidityRootV1 = decode(&raw, "test")?;
                Ok(root.retained_work.last().unwrap().job_id.clone())
            })
            .unwrap();
        let claimed = claim_procedural_feedback_job(
            &storage,
            &scope,
            &budget,
            &rec_job_id,
            "worker:rec",
            now + 120,
            now + 3,
        )
        .unwrap();
        // Commit a single reconciliation page via commit_reconciliation_page to persist a real checkpoint.
        let root_after_claim: bm_core::memory::ProceduralSubjectValidityRootV1 = storage
            .with_snapshot(|snap| {
                decode(
                    &snap
                        .get_json(super::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &root_key)?
                        .unwrap(),
                    "test",
                )
            })
            .unwrap();
        let work = match &claimed.work {
            bm_core::memory::ProceduralLearningWorkV1::Reconcile { source } => source.clone(),
            _ => panic!("expected reconcile work"),
        };
        let exp_manifest_key = agent_tool_experience_scope_manifest_key(
            "space:verify",
            &AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: "subject:verify".into(),
            },
        )
        .unwrap();
        let exp_manifest: AgentToolExperienceScopeManifestV1 = storage
            .with_snapshot(|snap| {
                decode(
                    &snap
                        .get_json(
                            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                            &exp_manifest_key,
                        )?
                        .unwrap(),
                    "test",
                )
            })
            .unwrap();
        let pins = bm_core::memory::ProceduralReconciliationManifestPinsV1 {
            agent_tool: bm_core::memory::ProceduralReconciliationManifestPinV1::Present {
                revision: exp_manifest.revision,
                bindings_digest: exp_manifest.bindings_digest,
            },
            runtime_skill: bm_core::memory::ProceduralReconciliationManifestPinV1::Absent,
        };
        let mut checkpoint = bm_core::memory::ProceduralReconciliationCheckpointV1::begin(
            &work,
            &root_after_claim,
            pins.clone(),
            now + 4,
        )
        .unwrap();
        checkpoint.cursor =
            bm_core::memory::ProceduralReconciliationCursorV1::RuntimeSkill { after: None };
        checkpoint.current_manifests = pins;
        checkpoint.page_number = 1;
        checkpoint.updated_at = now + 4;
        checkpoint.content_digest = checkpoint.canonical_digest().unwrap();
        let page_commit = super::reconciliation::commit_reconciliation_page(
            &storage,
            &scope,
            &budget,
            super::reconciliation::ProceduralReconciliationPageInput {
                claimed_job: claimed,
                lease_owner: "worker:rec".into(),
                actor_subject_id: "worker:rec".into(),
                checkpoint,
                action: super::reconciliation::ProceduralReconciliationPageAction::Advance,
                mutations: vec![],
                preconditions: vec![],
                now: now + 4,
            },
        )
        .unwrap();
        // Confirm healthy before tampering checkpoint receipt.
        let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
        let ok_findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            ok_findings.is_empty(),
            "checkpointed store should be clean: {ok_findings:?}"
        );
        // Tamper the checkpoint receipt's committed_at_unix_secs.
        let ckpt_receipt_key = page_commit.receipt.identity.storage_key();
        let mut ckpt_receipt: MemoryMutationReceipt = storage
            .with_snapshot(|snap| {
                decode(
                    &snap
                        .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &ckpt_receipt_key)?
                        .unwrap(),
                    "test",
                )
            })
            .unwrap();
        ckpt_receipt.committed_at_unix_secs += 10;
        commit_raw_puts(
            &storage,
            "fault-6-tamper-ckpt-receipt",
            vec![(
                MEMORY_MUTATION_RECEIPT_NAMESPACE,
                ckpt_receipt_key,
                encode(&ckpt_receipt, "test").unwrap(),
            )],
        );
        let findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            findings
                .iter()
                .any(|f| { f.namespace.as_deref() == Some(PROCEDURAL_FEEDBACK_JOB_NAMESPACE) }),
            "tampered checkpoint receipt must fail verifier: {findings:?}"
        );
    }

    // 8. Fault 7: Deleted ProceduralSourceDependentsRootV1 for GovernedEvidenceDocument.
    {
        let storage = open_in_memory();
        let (budget, _, _, _, _, _, _, _, _) = seed_healthy_procedural_store(&storage, now);
        let root_keys: Vec<String> = storage
            .with_snapshot(|snap| {
                Ok(snap
                    .list_json_prefix(PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE, "")?
                    .into_iter()
                    .map(|(k, _)| k)
                    .collect())
            })
            .unwrap();
        assert!(!root_keys.is_empty());
        let mut del = WriteBatch::new("fault-7-del-source-root");
        for k in root_keys {
            del.mutations.push(Mutation::DeleteJson {
                namespace: PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE.into(),
                key: k,
            });
        }
        storage.commit(del).unwrap();
        let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
        let findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            findings
                .iter()
                .any(|f| { f.namespace.as_deref() == Some(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE) }),
            "missing source dependents root for governed doc must fail verifier: {findings:?}"
        );
    }

    // 9. Fault 8: Corrupted ProceduralSelectionAuthority record.
    {
        let storage = open_in_memory();
        let (budget, _, _, _, _, _, _, _, _) = seed_healthy_procedural_store(&storage, now);
        commit_raw_puts(
            &storage,
            "fault-8-corrupt-selection",
            vec![(
                PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
                "corrupt-key".into(),
                serde_json::json!({ "broken": true }),
            )],
        );
        let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
        let findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            findings.iter().any(|f| {
                f.namespace.as_deref() == Some(PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE)
            }),
            "corrupted selection authority must fail verifier: {findings:?}"
        );
    }

    // 10. Fault 9: Orphan/mismatched RuntimeSkillScopeManifest.
    {
        let storage = open_in_memory();
        let (budget, _, _, _, _, _, _, _, _) = seed_healthy_procedural_store(&storage, now);
        let orphan_skill = make_runtime_skill(
            "space:verify",
            "subject:verify",
            RuntimeSkillCreationRef::TaskLearningPromotion {
                learning_id: "orphan-manifest".into(),
                learning_digest: format!("sha256:{}", "8".repeat(64)),
            },
            vec![],
            RuntimeSkillLifecycleState::Active,
            now,
        );
        let owning_scope = RuntimeSkillOwningScope::Subject {
            mounted_subject_id: "subject:verify".into(),
        };
        let orphan_manifest = RuntimeSkillScopeManifest::build(
            1,
            "space:verify",
            owning_scope.clone(),
            vec![RuntimeSkillOwnerBinding::from_record(&orphan_skill).unwrap()],
            64,
        )
        .unwrap();
        let manifest_key = runtime_skill_scope_manifest_key("space:verify", &owning_scope).unwrap();
        // Write manifest WITHOUT writing the runtime skill record itself.
        commit_raw_puts(
            &storage,
            "fault-9-orphan-runtime-manifest",
            vec![(
                RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                manifest_key,
                encode(&orphan_manifest, "test").unwrap(),
            )],
        );
        let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
        let findings = storage
            .with_snapshot(|snap| verifier.verify_domain(snap))
            .unwrap();
        assert!(
            findings
                .iter()
                .any(|f| { f.namespace.as_deref() == Some(RUNTIME_SKILL_RECORD_NAMESPACE) }),
            "orphan runtime skill manifest must fail verifier: {findings:?}"
        );
    }
}

struct FailingStorageSnapshot;

fn mock_storage_err(msg: &'static str) -> Error {
    Error::storage("mock_io", std::io::Error::other(msg))
}

impl StorageSnapshot for FailingStorageSnapshot {
    fn get_json(&self, _namespace: &str, _key: &str) -> Result<Option<Value>> {
        Err(mock_storage_err("simulated storage read failure"))
    }

    fn list_json_prefix(&self, _namespace: &str, _prefix: &str) -> Result<Vec<(String, Value)>> {
        Err(mock_storage_err("simulated storage list failure"))
    }

    fn list_json_range(
        &self,
        _namespace: &str,
        _start_inclusive: &str,
        _end_inclusive: &str,
    ) -> Result<Vec<(String, Value)>> {
        Err(mock_storage_err("simulated storage range failure"))
    }

    fn list_json_keys_prefix_window(
        &self,
        _namespace: &str,
        _prefix: &str,
        _after_key: Option<&str>,
        _limit: usize,
    ) -> Result<Vec<String>> {
        Err(mock_storage_err("simulated window failure"))
    }

    fn count_json_prefix(&self, _namespace: &str, _prefix: &str) -> Result<usize> {
        Err(mock_storage_err("simulated count failure"))
    }

    fn query_catalog_window(
        &self,
        _query: &crate::storage::transcript_index::CatalogWindowQuery<'_>,
    ) -> Result<Vec<(String, bm_core::memory::ConversationCatalogHead)>> {
        Err(mock_storage_err("simulated catalog failure"))
    }

    fn query_message_index_window(
        &self,
        _query: &crate::storage::transcript_index::MessageIndexWindowQuery<'_>,
    ) -> Result<Vec<crate::storage::transcript_index::MessageIndexWindowHit>> {
        Err(mock_storage_err("simulated message failure"))
    }

    fn get_blob(&self, _namespace: &str, _key: &str) -> Result<Option<Vec<u8>>> {
        Err(mock_storage_err("simulated blob failure"))
    }

    fn list_blob_keys_prefix(&self, _namespace: &str, _prefix: &str) -> Result<Vec<String>> {
        Err(mock_storage_err("simulated blob list failure"))
    }

    fn read_events(&self) -> Result<Vec<crate::storage::types::MemoryStoreEvent>> {
        Err(mock_storage_err("simulated events failure"))
    }

    fn export_snapshot(&self) -> Result<crate::storage::types::StoreSnapshot> {
        Err(mock_storage_err("simulated snapshot failure"))
    }

    fn generation(&self) -> Result<u64> {
        Err(mock_storage_err("simulated generation failure"))
    }
}

#[test]
fn procedural_domain_verifier_propagates_storage_io_errors() {
    let storage = open_in_memory();
    let budget = budget_for(&storage, current_unix_secs());
    let verifier = ProceduralDomainVerifier::from_runtime_budget(&budget);
    let err = verifier
        .verify_domain(&FailingStorageSnapshot)
        .expect_err("storage error must propagate instead of becoming a finding");
    assert!(
        matches!(err, Error::Storage { .. }),
        "expected Error::Storage, got {err:?}"
    );
}

#[test]
fn non_target_application_ledger_key_mismatch_fails_closed_before_target_filter() {
    let storage = open_in_memory();
    let now = current_unix_secs();
    let (budget, scope, _, job, _, _, _, _, _) = seed_healthy_procedural_store(&storage, now);
    let src_id = job.feedback_source().unwrap().identity.clone();
    let conv_key = ConversationKey::new(
        &src_id.memory_space_id,
        &src_id.channel_id,
        &src_id.conversation_id,
    )
    .unwrap();
    let turn_key = TranscriptTurnHeader::storage_key_for(
        &conv_key,
        &src_id.mounted_subject_id,
        &src_id.turn_id,
    );
    let rec = storage
        .with_snapshot(|snap| {
            let raw = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .unwrap();
            let hdr: TranscriptTurnHeader = decode(&raw, "test")?;
            crate::runtime::transcript_store::keyring_and_pages::load_and_project_turn_record_in_snapshot(snap, &hdr)
        })
        .unwrap();

    // Build a canonically valid application ledger for a DIFFERENT (non-target) turn
    // and store it under `job.job_id`, so `ledger.validate()` succeeds AND `ledger.identity`
    // is outside `targets`, proving `ledger.job_id != ledger_key` fails closed BEFORE `!targets.contains`.
    let ledger: bm_core::memory::ProceduralFeedbackApplicationLedgerV3 = storage
        .with_snapshot(|snap| {
            let raw = snap
                .get_json(
                    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                    &job.job_id,
                )?
                .unwrap();
            decode(&raw, "test")
        })
        .unwrap();
    let mut other_src = job.feedback_source().unwrap().clone();
    other_src.identity.turn_id = "turn:non-target-other".into();
    let other_job = ProceduralFeedbackJobV2::pending_work(
        bm_core::memory::ProceduralLearningWorkV1::Feedback { source: other_src },
        job.max_attempts,
        job.created_at,
    )
    .unwrap();
    let other_ledger = bm_core::memory::ProceduralFeedbackApplicationLedgerV3::build(
        &other_job,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        ledger.validity_epoch,
        ledger.validity_reconciliation_job_id.clone(),
        ledger.completed_at,
    )
    .unwrap();
    other_ledger.validate().unwrap();
    assert_ne!(other_ledger.job_id, job.job_id);
    storage
        .commit(
            WriteBatch::new("tamper-non-target-ledger").with_mutation(put_json(
                PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                &job.job_id,
                encode(&other_ledger, "test").unwrap(),
            )),
        )
        .unwrap();

    let err = storage
        .with_snapshot(|snap| {
            plan_transcript_learning_lifecycle_in_snapshot(
                snap,
                &scope,
                &budget,
                &[(rec.clone(), rec.clone())],
                TranscriptLifecycleTransition::DeleteRaw,
                now + 2,
            )
        })
        .err()
        .expect("mismatched non-target ledger key MUST fail closed before target filter");
    assert!(
        err.to_string()
            .contains("application ledger key differs from job identity"),
        "unexpected error: {err}"
    );
}

//! R-Batch 2 negative-case and regression tests (`NV-05`, `NV-06`, `NV-07`):
//! - `NV-05` (`F-02`): Single-item `DeleteRaw` atomic cross-plane withdrawal (message-cited
//!   `LongTermMemory`/Facet/Graph, `SubjectSoul`, `PerceptionSourceDependentsRootV1`) while
//!   preserving valid Skills + `O(1)` rejection of `ToolResult` covered by `learning_evidence`.
//! - `NV-06` (`F-04`, `F-05`): Open-turn `DeleteRaw` redact-before-settle (zero orphan synthetic
//!   `ToolResult`, alias `external_thread_id` preserved, valid digest) + `Mask` recomputation of
//!   `last_execution_observation_turn_id` + unconditional `ConversationMeta` CAS fence.
//! - `NV-07` (`F-15`, `F-16`): `AuxManifest`-verified `replay_transcript` (canonical 4-tuple
//!   ordering, orphan exclusion, digest tamper fail-closed) + `learning_work_enqueued` wake on
//!   `Pending`/validity root with zero spurious wake on `Cancelled`.

pub(super) use std::collections::BTreeMap;
pub(super) use std::sync::atomic::{AtomicUsize, Ordering};
pub(super) use std::sync::Arc;

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) use bm_core::feature_gate::ProfileId;
pub(super) use bm_core::memory::{
    build_long_term_memory_facet_index_doc, build_memory_graph_persistence_plan,
    canonical_turn_learning_digest, compute_canonical_turn_digest_v3, long_term_version_head_key,
    long_term_version_material_key, long_term_version_scope_manifest_key,
    plan_long_term_memory_upsert, plan_subject_soul_generation_layer_delta_v1,
    plan_subject_soul_provision_v1, plan_temporal_memory_graph_write,
    post_turn_governance_turn_header_digest, AdmittedAgentToolEvidenceV1,
    AssistantMessageSettlement, BeginTurnIntent, CanonicalTurnCommitmentV1, CanonicalTurnDelta,
    ConversationKey, ConversationMeta, ConversationScope, ConversationTranscriptStore,
    CreateConversationIntent, EvidenceBacklink, FinishTurnIntent, HostRefVisibility, IngressKind,
    LongTermMemoryDraft, LongTermMemoryEntryPlan, LongTermMemoryHeadManifest, LongTermMemoryKind,
    LongTermMemoryProvenance, LongTermMemoryRetainedRevisionDigest,
    LongTermMemoryVersionHeadBinding, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionScopeManifest, MemoryEvidenceAuthority, MemoryGraphEdge, MemoryGraphNode,
    MemoryGraphNodeKind, MemoryGraphOwnerBinding, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryPrivacyClass, MemorySubjectVisibilityPolicy,
    MemoryTurnDeliveryStatus, MemoryTurnProjectionReceiptV2, MemoryTurnProtocol, MemoryTurnSource,
    PerceptionEpisodeSourceRef, PerceptionReplyEvidenceV1, PerceptionSourceDependentEdgeV1,
    PerceptionSourceDependentKindV1, PerceptionSourceDependentsRootV1, PerceptionSourceKey,
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceIdentityV2, PostTurnGovernanceJob,
    PostTurnGovernanceJobStatusV2, PostTurnGovernancePrivacyAuthorityV1,
    PostTurnLearningEvidenceV3, PrivateFactScope, ProceduralApplicabilityContextV1,
    ProceduralFeedbackAuthorityV2, ProceduralFeedbackIdentityV1, ProceduralFeedbackJobV2,
    ProceduralProducerClaimsV1, ProceduralProducerPrincipalV1, ProceduralProducerScopeV1,
    ProceduralProducerSourceAuthorityV1, ProceduralProducerSpecV1, ProceduralProducerStateV1,
    ProceduralProducerToolV1, ProceduralProjectionIdentityV1, ProceduralSourceSensitivity,
    SoulTurnSourceAdmissionV1, SoulTurnSourcePurposeV1, StaleOpenTurnPolicy, SubjectDescriptor,
    SubjectRegistry, SubjectScopedRuntime, SubjectSoulExpectedStateV1,
    SubjectSoulFoundingCharterSeedV1, SubjectSoulGenerationLayerAuthorityV1,
    SubjectSoulGenerationLayerBasisV1, SubjectSoulGenerationLayerDeltaPlanV1,
    SubjectSoulGenerationLayerIntentV1, SubjectSoulGenerationLayerKindV1,
    SubjectSoulGenerationLayerMutationV1, SubjectSoulManifestAddressV1, SubjectSoulOwnedDocumentV1,
    SubjectSoulOwnerV1, SubjectSoulProvisionIntentV1, SubjectSoulProvisionPlanV1,
    SubjectSoulReadOutcomeV1, SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1,
    SubjectSoulReadViewV1, SubjectSoulRevisionAddressBindingsV1, SubjectSoulSourceRefV1,
    SubjectSoulVerifiedSnapshotV1, ToolExecutionFactV1, ToolExecutionOutcome,
    ToolObservationDigest, ToolResultOutcome, TranscriptAppendIntent, TranscriptAssistantMessage,
    TranscriptAttrEnvelope, TranscriptAttrGovernance, TranscriptAttrRedactionPolicy,
    TranscriptAttrScope, TranscriptAttrSource, TranscriptAttrSourceKind, TranscriptAttrTarget,
    TranscriptAttrValueKind, TranscriptEvidenceRef, TranscriptInputMessage, TranscriptItemInput,
    TranscriptItemPayload, TranscriptItemRecord, TranscriptLifecycleGranularity,
    TranscriptLifecycleRequest, TranscriptLifecycleState, TranscriptLifecycleTransition,
    TranscriptPerceptionSourceUseV1, TranscriptReplayView, TranscriptTurnHeader,
    TranscriptTurnRecord, TurnExecutionObservation, TurnLedger, TurnLedgerStatus, TurnPhase,
    TurnTerminalStatus, LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION, MEMORY_FACET_INDEX_NAMESPACE,
    MEMORY_GRAPH_NODE_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION, PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
};
pub(super) use bm_core::skills::{
    runtime_skill_scope_manifest_key, AgentToolRegistryRef, AgentToolRegistryScope,
    RuntimeSkillApplicability, RuntimeSkillCapabilityAffinity, RuntimeSkillCreationRef,
    RuntimeSkillEvidenceBinding, RuntimeSkillEvidenceKind, RuntimeSkillFailureMode,
    RuntimeSkillIntrinsicContract, RuntimeSkillLifecycle, RuntimeSkillLifecycleState,
    RuntimeSkillOwnerBinding, RuntimeSkillOwnerRecord, RuntimeSkillOwningScope,
    RuntimeSkillProceduralContent, RuntimeSkillProjectionPolicy, RuntimeSkillScopeManifest,
    RuntimeSkillTrigger, RuntimeSkillTriggerKind, RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
};
pub(super) use serde_json::json;
pub(super) use sha2::{Digest, Sha256};

pub(super) use crate::learning_wake::LearningWakeScopeMode;
pub(super) use crate::runtime::perception_store::{
    perception_episode_storage_key, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
};
pub(super) use crate::runtime::procedural_store::producer::control_procedural_producer;
pub(super) use crate::runtime::procedural_store::{
    ProceduralSelectionAuthority, ProceduralStore, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
    RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};
pub(super) use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};
pub(super) use crate::runtime::scoped_adapters::facet_planner::plan_governed_owner_facet_index_changes_in_snapshot;
pub(super) use crate::runtime::scoped_adapters::graph_closure::temporal_memory_graph_plan_mutations;
pub(super) use crate::runtime::scoped_adapters::lifecycle_hooks::SdkTranscriptLifecycleHooks;
pub(super) use crate::runtime::soul_store::keys::{
    soul_layer_key, subject_soul_revision_material_key, subject_soul_scope_key,
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
pub(super) use crate::runtime::soul_store::write::{
    SubjectSoulStoreMutationPlan, SubjectSoulStorePostImage,
};
pub(super) use crate::runtime::transcript_store::batch_enqueues_learning_work;
pub(super) use crate::runtime::transcript_store::keys::transcript_attr_storage_key;
pub(super) use crate::runtime::transcript_store::lifecycle::NoopLifecycleHooks;
pub(super) use crate::runtime::transcript_store::lifecycle_plan::{
    plan_transcript_lifecycle_in_snapshot, TranscriptLifecyclePlanOptions,
};
pub(super) use crate::storage::config::StoreBackendConfig;
pub(super) use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
pub(super) use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch,
    WritePrivilege,
};
#[cfg(feature = "nonproduction-replay-harness")]
pub(super) use crate::{
    default_agent_subject_id, default_memory_space_id, MemoryCapabilityPolicy, MemoryClock,
    MemoryIdentity, MemoryPrivacyPolicy, MemoryRuntime, MemoryScope, MemoryStoreHandle,
    MemoryTranscriptReplayRequest, MemoryTranscriptTimelineRequest, TranscriptTimelineAnchor,
};
pub(super) use crate::{MemoryLearningAttachmentIdentity, MemoryLearningWakeSink};

pub(super) use super::{current_unix_secs, ScopedStoragePlatform};

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) struct FixedClock(pub(super) u64);
#[cfg(feature = "nonproduction-replay-harness")]
impl MemoryClock for FixedClock {
    fn now_secs(&self) -> u64 {
        self.0
    }
}

pub(super) struct CountingWakeSink(Arc<AtomicUsize>);
impl MemoryLearningWakeSink for CountingWakeSink {
    fn wake(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

pub(super) fn sha(label: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(label.as_bytes()))
}

pub(super) fn open_bound_platform(
    space: &str,
    subject: &str,
) -> (ScopedStoragePlatform, PrivateFactScope) {
    let cfg = StoreBackendConfig::in_memory(crate::runtime::test_host_profile()).unwrap();
    let platform = ScopedStoragePlatform::open_in_memory(cfg)
        .unwrap()
        .with_scope(
            StoreEventScope::new("agent-r2", subject, "cli", "chat-r2")
                .with_memory_space(space.to_string()),
        );
    let mut reg = SubjectRegistry::empty(space);
    reg.upsert_subject(SubjectDescriptor::agent_persona(subject, "Agent"))
        .unwrap();
    let (platform, _) = platform.bind_authority(None, &reg).unwrap();
    let mut scoped =
        SubjectScopedRuntime::single_agent_default("owner-r2", "agent-r2", None).unwrap();
    scoped.memory_space_id = space.to_string();
    scoped.mounted_subject_id = subject.to_string();
    scoped.actor_subject_id = subject.to_string();
    let access = PrivateFactScope::resolve(&reg, &scoped).unwrap();
    (platform, access)
}

pub(super) fn test_source() -> MemoryTurnSource {
    MemoryTurnSource {
        ingress: IngressKind::User,
        channel: "cli".to_string(),
        provider: None,
        protocol: MemoryTurnProtocol::Native,
        endpoint: None,
        model_alias: None,
        model_resolved: None,
        request_id: None,
        client_conversation_hint: None,
    }
}

pub(super) fn user_item(text: &str, at: u64) -> TranscriptItemInput {
    TranscriptItemInput::UserMessage {
        text: text.to_string(),
        attachments: Vec::new(),
        steering: false,
        observed_at: at,
        reply_to_item_id: None,
        actor: None,
        external_content: false,
    }
}

pub(super) fn assistant_item(text: &str, at: u64) -> TranscriptItemInput {
    TranscriptItemInput::AssistantMessage {
        text: text.to_string(),
        attachments: Vec::new(),
        settlement: AssistantMessageSettlement::Complete,
        observed_at: at,
        reply_to_item_id: None,
        actor: None,
        external_content: false,
    }
}

pub(super) fn begin_intent(
    key: &ConversationKey,
    turn_id: &str,
    items: Vec<TranscriptItemInput>,
    now: u64,
) -> BeginTurnIntent {
    BeginTurnIntent {
        key: key.clone(),
        turn_id: turn_id.to_string(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        initial_items: items,
        source: test_source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: now,
    }
}

pub(super) fn make_runtime_skill(space: &str, subject: &str, now: u64) -> RuntimeSkillOwnerRecord {
    RuntimeSkillOwnerRecord::build(
        space,
        RuntimeSkillOwningScope::Subject {
            mounted_subject_id: subject.to_string(),
        },
        RuntimeSkillCreationRef::TaskLearningPromotion {
            learning_id: "learning-nv05a".to_string(),
            learning_digest: sha("learning-nv05a"),
        },
        1,
        RuntimeSkillIntrinsicContract {
            schema_version: RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
            applicability: RuntimeSkillApplicability::Global,
            triggers: vec![RuntimeSkillTrigger {
                kind: RuntimeSkillTriggerKind::QueryIntent,
                canonical_ref: "brew-tea".to_string(),
            }],
            constraints: Vec::new(),
            premises: Vec::new(),
            failure_modes: vec![RuntimeSkillFailureMode::ExecutionFailed],
            evidence_bindings: vec![RuntimeSkillEvidenceBinding {
                kind: RuntimeSkillEvidenceKind::GovernedEvidence,
                safe_ref: "skill:nv05a".to_string(),
                source_digest: sha("skill-nv05a-src"),
            }],
            projection_policy: RuntimeSkillProjectionPolicy {
                privacy_class: MemoryPrivacyClass::SharedWithSubject,
                model_projection_allowed: true,
                require_all_mandatory_premises: true,
            },
            capability_affinities: vec![RuntimeSkillCapabilityAffinity::ProceduralRecall],
        },
        RuntimeSkillProceduralContent {
            title: "Brew oolong tea".to_string(),
            topic: "tea".to_string(),
            summary: "Steep oolong cleanly".to_string(),
            procedure: "Steep at 90C for 2 minutes.".to_string(),
        },
        RuntimeSkillLifecycle::created(now).unwrap(),
        MemoryPrivacyClass::SharedWithSubject,
    )
    .unwrap()
}

pub(super) fn make_attr(
    key: &ConversationKey,
    turn_id: &str,
    msg_id: Option<&str>,
    attr_id: &str,
    created_at: u64,
) -> TranscriptAttrEnvelope {
    TranscriptAttrEnvelope {
        attr_id: attr_id.to_string(),
        target: TranscriptAttrTarget {
            key: key.clone(),
            scope: if msg_id.is_some() {
                TranscriptAttrScope::Message
            } else {
                TranscriptAttrScope::Turn
            },
            turn_id: turn_id.to_string(),
            message_id: msg_id.map(str::to_string),
        },
        key: "host.ui.note".to_string(),
        value_kind: TranscriptAttrValueKind::JsonObject,
        schema_ref: None,
        value: json!({"tag": attr_id}),
        visibility: HostRefVisibility::HostUi,
        source: TranscriptAttrSource {
            writer: "host".to_string(),
            source_kind: TranscriptAttrSourceKind::HostReported,
            written_at: created_at,
            audit_reason: "nv07".to_string(),
        },
        governance: TranscriptAttrGovernance {
            max_value_bytes: 1024,
            redaction_policy: TranscriptAttrRedactionPolicy::FollowTranscript,
            export_allowed: false,
        },
        links: Vec::new(),
        created_at,
        updated_at: created_at,
    }
}

mod nv05;
mod nv05_guards;
mod nv06;
mod nv07;

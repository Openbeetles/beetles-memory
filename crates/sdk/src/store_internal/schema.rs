#![allow(unused_imports)]
#[cfg_attr(feature = "target-esp", path = "schema/thick_plane_decoders_esp.rs")]
mod thick_plane_decoders;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use bm_core::feature_gate::ProfileId;

use bm_core::memory::{
    canonical_relationship_source_revision_ref_v1, governed_evidence_source_locator_digest,
    long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, memory_facet_manifest_key, memory_graph_scope_digest,
    memory_graph_scope_manifest_key, scoped_governed_evidence_document_key,
    scoped_long_term_control_storage_key, scoped_memory_facet_owner_storage_key,
    validate_governed_evidence_document, validate_memory_graph_scope_manifest, ControlEffectRef,
    EvidenceBacklink, EvidenceDocumentScope, GovernedEvidenceDocument,
    GovernedEvidenceDocumentSourceKind, GovernedEvidenceSourceRef, LongTermMemoryControlAuditEvent,
    LongTermMemoryControlRevision, LongTermMemoryHeadManifest, LongTermMemoryTombstone,
    LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest, MemoryFacetIndexDoc,
    MemoryFacetIndexManifest, MemoryFacetPostingDoc, MemoryGraphBacklinkMembership,
    MemoryGraphEdge, MemoryGraphEdgeMembership, MemoryGraphNode, MemoryGraphNodeMembership,
    MemoryGraphRecallIndexDoc, MemoryGraphRevisionDoc, MemoryGraphScopeManifest,
    MemoryLongTermGovernancePolicy, MemoryMutationAuditRecord, MemoryMutationOperationIdentity,
    MemoryMutationReceipt, MemoryPrivacyClass, PostTurnGovernanceBindingRevisionIndexV1,
    PostTurnGovernanceBindingSnapshotV1, PostTurnGovernanceJob, PostTurnGovernanceScopeIndexV4,
    ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackJobV2, ProceduralFeedbackScopeIndexV2,
    RelationshipSourceConstitutionV1, RelationshipSourceControlOutcomeV1,
    RelationshipSourceControlReportV1, RelationshipSourceScopeManifestV1,
    SubjectSoulGenerationTombstoneV1, SubjectSoulLifecycleHeadV1, SubjectSoulMutationOutcomeV1,
    SubjectSoulMutationReportV1, SubjectSoulOwnedDocumentV1, SubjectSoulRelationshipProjectionV1,
    SubjectSoulRevisionMaterialV1, SubjectSoulScopeManifestV1,
    GOVERNED_EVIDENCE_DOCUMENT_SCHEMA_VERSION, GOVERNED_EVIDENCE_SOURCE_REF_SCHEMA_VERSION,
    LONG_TERM_CONTROL_AUDIT_NAMESPACE, LONG_TERM_CONTROL_REVISION_NAMESPACE,
    LONG_TERM_CONTROL_SCHEMA_VERSION, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE, LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
    MEMORY_FACET_INDEX_NAMESPACE, MEMORY_FACET_POSTING_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE, MEMORY_GRAPH_SCHEMA_VERSION, MEMORY_MUTATION_AUDIT_NAMESPACE,
    MEMORY_MUTATION_RECEIPT_NAMESPACE, POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
};

use bm_core::platform::MemorySystemKind;

use bm_core::skills::{
    canonical_runtime_skill_owner_key, runtime_skill_scope_manifest_key,
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceScopeManifestV1, RuntimeSkillOwnerRecord, RuntimeSkillOwningScope,
    RuntimeSkillScopeManifest, RUNTIME_SKILL_SCOPE_MANIFEST_SCHEMA_VERSION,
};

use bm_core::{Error, Result};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::StorePhysicalOwningScope;

use sha2::{Digest, Sha256};

use crate::store_internal::config::{profile_memory_system_kind, StoreBackendKind};

use crate::store_internal::perception::{
    PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_MEDIA_NAMESPACE,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
    PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE, PERCEPTION_SOURCE_FENCE_NAMESPACE,
    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, PERCEPTION_TURN_TAINT_NAMESPACE,
};

use crate::store_internal::recall_index::{
    decode_typed_recall_index, ActiveTaskRunByChatIndex, ArchiveRecallAddress,
    ContinuityCapsuleScopeIndex, ConversationRecallManifest, ConversationTranscriptAuxManifest,
    ConversationTranscriptPageIndex, TaskLearningByChatIndex, TypedRecallIndex,
    ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE, ARCHIVE_RECALL_ADDRESS_NAMESPACE,
    CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE, CONVERSATION_RECALL_MANIFEST_NAMESPACE,
    CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE, CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
    TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
};

pub use super::manifest::{
    StoreProjectionScope, StoreSchemaManifest, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};

pub(crate) const LONG_TERM_VERSION_MATERIAL_NAMESPACE: &str = "long_term_version_materials";

pub(crate) const LONG_TERM_HEAD_MANIFEST_NAMESPACE: &str = "long_term_head_manifests";

pub(crate) const LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE: &str =
    "long_term_version_scope_manifests";

pub(crate) const RUNTIME_SKILL_RECORD_NAMESPACE: &str = "runtime_skill_records";

pub(crate) const RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE: &str = "runtime_skill_scope_manifests";

pub(crate) const AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE: &str =
    "agent_tool_experience_revision_materials";

pub(crate) const AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE: &str = "agent_tool_experience_owner_heads";

pub(crate) const AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE: &str =
    "agent_tool_experience_scope_manifests";

pub(crate) const PROCEDURAL_FEEDBACK_JOB_NAMESPACE: &str = "procedural_feedback_jobs";

pub(crate) const PROCEDURAL_PRODUCER_BINDING_NAMESPACE: &str = "procedural_producer_bindings";

pub(crate) const PROCEDURAL_PRODUCER_HEAD_NAMESPACE: &str = "procedural_producer_heads";

pub(crate) const PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE: &str = "procedural_subject_validity_roots";

pub(crate) const PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE: &str =
    "procedural_subject_initializations";

pub(crate) const PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE: &str = "procedural_source_dependents";

pub(crate) const PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE: &str =
    "procedural_feedback_scope_indexes";

pub(crate) const PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE: &str =
    "procedural_feedback_application_ledgers";

pub(crate) const LEGACY_LONG_TERM_OWNER_NAMESPACE: &str = "long_term";

pub(crate) const LEGACY_RUNTIME_SKILL_RECALL_MANIFEST_NAMESPACE: &str =
    "runtime_skill_recall_manifests";

pub(crate) const GENERIC_SKILL_BLOB_NAMESPACE: &str = "skills";

pub(crate) const SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE: &str = "subject_soul_lifecycle_heads";

pub(crate) const SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE: &str = "subject_soul_revision_materials";

pub(crate) const SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE: &str = "subject_soul_scope_manifests";

pub(crate) const SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE: &str =
    "subject_soul_generation_tombstones";

pub(crate) const RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE: &str =
    "relationship_source_constitutions";

pub(crate) const RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE: &str =
    "relationship_source_scope_manifests";

pub(crate) const SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE: &str =
    "subject_soul_relationship_projections";

pub(crate) const SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE: &str = "subject_soul_operation_results";

pub(crate) const RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE: &str =
    "relationship_source_operation_results";

pub(crate) mod soul_layer;

pub(crate) fn subject_soul_scope_key(
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
) -> Result<String> {
    canonical_scoped_store_key("subject-soul", &[memory_space_id, subject_id, soul_id])
}

pub(crate) fn subject_soul_revision_material_key(
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
    generation: u64,
    revision: u64,
) -> Result<String> {
    if generation == 0 || revision == 0 {
        return Err(Error::invalid_input(
            "subject_soul_store_key",
            "generation and revision must be positive",
        ));
    }
    canonical_scoped_store_key(
        "subject-soul-material",
        &[
            memory_space_id,
            subject_id,
            soul_id,
            &generation.to_string(),
            &revision.to_string(),
        ],
    )
}

pub(crate) fn subject_soul_generation_tombstone_key(
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
    generation: u64,
) -> Result<String> {
    if generation == 0 {
        return Err(Error::invalid_input(
            "subject_soul_store_key",
            "generation must be positive",
        ));
    }
    canonical_scoped_store_key(
        "subject-soul-tombstone",
        &[
            memory_space_id,
            subject_id,
            soul_id,
            &generation.to_string(),
        ],
    )
}

pub(crate) fn relationship_source_scope_key(
    memory_space_id: &str,
    relationship_id: &str,
) -> Result<String> {
    canonical_scoped_store_key("relationship-source", &[memory_space_id, relationship_id])
}

pub(crate) fn relationship_source_revision_key(
    memory_space_id: &str,
    relationship_id: &str,
    revision: u64,
) -> Result<String> {
    canonical_relationship_source_revision_ref_v1(memory_space_id, relationship_id, revision)
        .map_err(|error| Error::invalid_input("relationship_source_store_key", error.to_string()))
}

pub(crate) fn canonical_mor_intent_digest_from_core_digest(
    core_intent_digest: &str,
) -> Result<String> {
    if core_intent_digest.len() != 64
        || !core_intent_digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(Error::invalid_input(
            "subject_soul_mor_intent_digest",
            "Core intent digest must be canonical bare lowercase sha256",
        ));
    }
    Ok(format!("sha256:{core_intent_digest}"))
}

pub(crate) fn subject_soul_relationship_projection_key(
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
    relationship_id: &str,
    generation: u64,
) -> Result<String> {
    if generation == 0 {
        return Err(Error::invalid_input(
            "subject_soul_relationship_projection_key",
            "generation must be positive",
        ));
    }
    canonical_scoped_store_key(
        "subject-soul-relationship-projection",
        &[
            memory_space_id,
            subject_id,
            soul_id,
            relationship_id,
            &generation.to_string(),
        ],
    )
}

pub(super) fn canonical_scoped_store_key(domain: &str, components: &[&str]) -> Result<String> {
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, domain.as_bytes());
    for component in components {
        let component = require_scope_component(component, "store_scoped_key", "component")?;
        hash_field(&mut hasher, component.as_bytes());
    }
    Ok(format!("scope:sha256:{:x}", hasher.finalize()))
}

const LEGACY_RUNTIME_SKILL_KEY_PREFIX: &str = "runtime_skill__";

const LEGACY_RUNTIME_SKILL_CONTENT_MARKER: &str = "<!-- beetle:runtime-skill -->";

const LEGACY_AGENT_TOOL_EXPERIENCE_KEY_PREFIX: &str = "agent_tool_experience__";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoreJsonDecoderKind {
    SubjectAuthority,
    ConversationCompaction,
    OpaqueExisting,
    SubjectSoulOwnedDocument,
    GenericSkillMeta,
    MemoryFacetIndex,
    MemoryFacetPosting,
    MemoryGraphNode,
    MemoryGraphEdge,
    MemoryGraphBacklink,
    MemoryGraphRecallIndex,
    MemoryGraphRevision,
    MemoryGraphManifest,
    MemoryGraphNodeMembership,
    MemoryGraphEdgeMembership,
    MemoryGraphBacklinkMembership,
    LongTermControlRevision,
    LongTermControlTombstone,
    LongTermGovernancePolicy,
    LongTermControlAudit,
    ControlPlaneScopeManifest,
    LongTermVersionMaterial,
    LongTermHeadManifest,
    LongTermVersionScopeManifest,
    GovernedEvidenceDocument,
    GovernedEvidenceSourceRef,
    GovernedEvidenceSourceClaimManifest,
    RuntimeSkillOwnerRecord,
    RuntimeSkillScopeManifest,
    AgentToolExperienceRevisionMaterial,
    AgentToolExperienceOwnerHead,
    AgentToolExperienceScopeManifest,
    ProceduralFeedbackJob,
    ProceduralProducerBinding,
    ProceduralProducerHead,
    ProceduralSubjectValidity,
    ProceduralSubjectInitialization,
    ProceduralSourceDependents,
    ProceduralFeedbackScopeIndex,
    ProceduralFeedbackApplicationLedger,
    ProceduralSelectionAuthority,
    ConversationRecallManifest,
    ConversationTranscriptPageIndex,
    ConversationTranscriptAuxManifest,
    ArchiveRecallAddress,
    ContinuityCapsule,
    ContinuityCapsuleScopeIndex,
    ActiveTaskRunByChatIndex,
    TaskLearningByChatIndex,
    RecallOwnerScopeBinding,
    PostTurnGovernanceBindingSnapshot,
    PostTurnGovernanceBindingRevisionIndex,
    PostTurnGovernanceJob,
    PostTurnGovernanceScopeIndex,
    MemoryMutationReceipt,
    MemoryMutationAudit,
    SubjectSoulLifecycleHead,
    SubjectSoulRevisionMaterial,
    SubjectSoulScopeManifest,
    SubjectSoulGenerationTombstone,
    RelationshipSourceConstitution,
    RelationshipSourceScopeManifest,
    SubjectSoulRelationshipProjection,
    SubjectSoulOperationResult,
    RelationshipSourceOperationResult,
    PerceptionEpisodeEvidence,
    PerceptionEpisodeTombstone,
    PerceptionSourceDependents,
    PerceptionTurnTaint,
    PerceptionSourceFence,
    PerceptionSourceAuthorization,
    PerceptionHistoricalAuthorization,
    PerceptionSourceRetentionBan,
    PerceptionSourceEpisodeCount,
    SubjectWorkingContinuity,
    ConversationMeta,
    ConversationTranscriptTurnHeader,
    ConversationTranscriptItem,
    GatewayResponseTurnMap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoreBlobDecoderKind {
    OpaqueExisting,
    GenericSkill,
    PerceptionMediaEvidence,
    ConversationTranscriptBlob,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoreLegacyAddressKind {
    LongTermOwner,
    RuntimeSkillRecallManifest,
    RuntimeSkillBlobKeyPrefix,
    RuntimeSkillBlobMarker,
    AgentToolExperienceBlobKeyPrefix,
    MixedRelationshipConstitution,
    LegacySession,
    LegacySessionSummary,
    LegacyTurnLedger,
    LegacyTurnContinuityEvidence,
    LegacyActiveWork,
    LegacyTask,
    LegacyConversationTranscriptAlias,
    LegacyConversationTranscript,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoreAddressAdmission<T> {
    Active(T),
    ForbiddenLegacy(StoreLegacyAddressKind),
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StoreJsonNamespaceContract {
    pub namespace: &'static str,
    pub decoder_kind: StoreJsonDecoderKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StoreBlobNamespaceContract {
    pub namespace: &'static str,
    pub decoder_kind: StoreBlobDecoderKind,
}

pub(crate) const STORE_JSON_NAMESPACE_REGISTRY: &[StoreJsonNamespaceContract] = &[
    StoreJsonNamespaceContract {
        namespace: "skill_meta",
        decoder_kind: StoreJsonDecoderKind::GenericSkillMeta,
    },
    opaque_json_namespace("execution_state"),
    opaque_json_namespace("long_term_extraction_state"),
    subject_soul_json_namespace("self_model"),
    subject_soul_json_namespace("self_authored_core"),
    subject_soul_json_namespace("core_revision_ledger"),
    subject_soul_json_namespace("self_continuity"),
    subject_soul_json_namespace("relationship_portfolio"),
    subject_soul_json_namespace("relationship_topology"),
    opaque_json_namespace("world_sense"),
    subject_soul_json_namespace("outer_voice"),
    subject_soul_json_namespace("soul_turn_persona_evidence"),
    subject_soul_json_namespace("autonomy_strategy"),
    subject_soul_json_namespace("autonomy_review"),
    subject_soul_json_namespace("inner_life"),
    subject_soul_json_namespace("felt_significance"),
    subject_soul_json_namespace("temperament_continuity"),
    subject_soul_json_namespace("inner_conflict"),
    subject_soul_json_namespace("mental_privacy"),
    subject_soul_json_namespace("private_doc"),
    subject_soul_json_namespace(bm_core::memory::SOUL_CONSTITUTIONAL_ROOT_NAMESPACE),
    subject_soul_json_namespace(bm_core::memory::SUBJECT_INWARD_RECORD_NAMESPACE),
    subject_soul_json_namespace(bm_core::memory::SUBJECT_RELATIONSHIP_OVERLAY_NAMESPACE),
    typed_json_namespace(
        super::platform::subject_authority::NAMESPACE,
        StoreJsonDecoderKind::SubjectAuthority,
    ),
    typed_json_namespace(
        super::compaction::CHECKPOINT,
        StoreJsonDecoderKind::ConversationCompaction,
    ),
    typed_json_namespace(
        super::compaction::GOVERNANCE,
        StoreJsonDecoderKind::ConversationCompaction,
    ),
    opaque_json_namespace("conversation_transcript_attr"),
    opaque_json_namespace("conversation_transcript_derived_ref"),
    opaque_json_namespace(
        crate::store_internal::transcript_query::TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
    ),
    opaque_json_namespace(
        crate::store_internal::transcript_query::TRANSCRIPT_CATALOG_STATE_NAMESPACE,
    ),
    opaque_json_namespace(crate::store_internal::message_index::NAMESPACE),
    opaque_json_namespace(
        crate::store_internal::transcript_query::TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
    ),
    typed_json_namespace(
        MEMORY_GRAPH_NODE_NAMESPACE,
        StoreJsonDecoderKind::MemoryGraphNode,
    ),
    typed_json_namespace(
        MEMORY_GRAPH_EDGE_NAMESPACE,
        StoreJsonDecoderKind::MemoryGraphEdge,
    ),
    typed_json_namespace(
        MEMORY_GRAPH_BACKLINK_NAMESPACE,
        StoreJsonDecoderKind::MemoryGraphBacklink,
    ),
    typed_json_namespace(
        MEMORY_GRAPH_INDEX_NAMESPACE,
        StoreJsonDecoderKind::MemoryGraphRecallIndex,
    ),
    typed_json_namespace(
        MEMORY_GRAPH_REVISION_NAMESPACE,
        StoreJsonDecoderKind::MemoryGraphRevision,
    ),
    typed_json_namespace(
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        StoreJsonDecoderKind::MemoryGraphManifest,
    ),
    typed_json_namespace(
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        StoreJsonDecoderKind::MemoryGraphNodeMembership,
    ),
    typed_json_namespace(
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        StoreJsonDecoderKind::MemoryGraphEdgeMembership,
    ),
    typed_json_namespace(
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        StoreJsonDecoderKind::MemoryGraphBacklinkMembership,
    ),
    typed_json_namespace(
        MEMORY_FACET_INDEX_NAMESPACE,
        StoreJsonDecoderKind::MemoryFacetIndex,
    ),
    typed_json_namespace(
        MEMORY_FACET_POSTING_NAMESPACE,
        StoreJsonDecoderKind::MemoryFacetPosting,
    ),
    typed_json_namespace(
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        StoreJsonDecoderKind::LongTermControlRevision,
    ),
    typed_json_namespace(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        StoreJsonDecoderKind::LongTermControlTombstone,
    ),
    typed_json_namespace(
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
        StoreJsonDecoderKind::LongTermGovernancePolicy,
    ),
    typed_json_namespace(
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
        StoreJsonDecoderKind::LongTermControlAudit,
    ),
    typed_json_namespace(
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
        StoreJsonDecoderKind::ControlPlaneScopeManifest,
    ),
    StoreJsonNamespaceContract {
        namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        decoder_kind: StoreJsonDecoderKind::LongTermVersionMaterial,
    },
    StoreJsonNamespaceContract {
        namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        decoder_kind: StoreJsonDecoderKind::LongTermHeadManifest,
    },
    StoreJsonNamespaceContract {
        namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        decoder_kind: StoreJsonDecoderKind::LongTermVersionScopeManifest,
    },
    typed_json_namespace(
        "governed_evidence_documents",
        StoreJsonDecoderKind::GovernedEvidenceDocument,
    ),
    typed_json_namespace(
        "governed_evidence_source_refs",
        StoreJsonDecoderKind::GovernedEvidenceSourceRef,
    ),
    typed_json_namespace(
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
        StoreJsonDecoderKind::GovernedEvidenceSourceClaimManifest,
    ),
    typed_json_namespace(
        "continuity_capsule",
        StoreJsonDecoderKind::ContinuityCapsule,
    ),
    subject_soul_json_namespace("private_garden"),
    opaque_json_namespace("remind_at"),
    opaque_json_namespace("task_run"),
    opaque_json_namespace("task_artifact"),
    opaque_json_namespace("task_learning"),
    StoreJsonNamespaceContract {
        namespace: RUNTIME_SKILL_RECORD_NAMESPACE,
        decoder_kind: StoreJsonDecoderKind::RuntimeSkillOwnerRecord,
    },
    StoreJsonNamespaceContract {
        namespace: RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        decoder_kind: StoreJsonDecoderKind::RuntimeSkillScopeManifest,
    },
    StoreJsonNamespaceContract {
        namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        decoder_kind: StoreJsonDecoderKind::AgentToolExperienceRevisionMaterial,
    },
    StoreJsonNamespaceContract {
        namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        decoder_kind: StoreJsonDecoderKind::AgentToolExperienceOwnerHead,
    },
    StoreJsonNamespaceContract {
        namespace: AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
        decoder_kind: StoreJsonDecoderKind::AgentToolExperienceScopeManifest,
    },
    typed_json_namespace(
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        StoreJsonDecoderKind::ProceduralFeedbackJob,
    ),
    typed_json_namespace(
        PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
        StoreJsonDecoderKind::ProceduralProducerBinding,
    ),
    typed_json_namespace(
        PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
        StoreJsonDecoderKind::ProceduralProducerHead,
    ),
    typed_json_namespace(
        PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
        StoreJsonDecoderKind::ProceduralSubjectValidity,
    ),
    typed_json_namespace(
        PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
        StoreJsonDecoderKind::ProceduralSubjectInitialization,
    ),
    typed_json_namespace(
        PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
        StoreJsonDecoderKind::ProceduralSourceDependents,
    ),
    typed_json_namespace(
        super::procedural_selection::NAMESPACE,
        StoreJsonDecoderKind::ProceduralSelectionAuthority,
    ),
    typed_json_namespace(
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
        StoreJsonDecoderKind::ProceduralFeedbackScopeIndex,
    ),
    typed_json_namespace(
        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
        StoreJsonDecoderKind::ProceduralFeedbackApplicationLedger,
    ),
    typed_json_namespace(
        CONVERSATION_RECALL_MANIFEST_NAMESPACE,
        StoreJsonDecoderKind::ConversationRecallManifest,
    ),
    typed_json_namespace(
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
        StoreJsonDecoderKind::ConversationTranscriptPageIndex,
    ),
    typed_json_namespace(
        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
        StoreJsonDecoderKind::ConversationTranscriptAuxManifest,
    ),
    typed_json_namespace(
        ARCHIVE_RECALL_ADDRESS_NAMESPACE,
        StoreJsonDecoderKind::ArchiveRecallAddress,
    ),
    typed_json_namespace(
        CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE,
        StoreJsonDecoderKind::ContinuityCapsuleScopeIndex,
    ),
    typed_json_namespace(
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
        StoreJsonDecoderKind::ActiveTaskRunByChatIndex,
    ),
    typed_json_namespace(
        TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
        StoreJsonDecoderKind::TaskLearningByChatIndex,
    ),
    typed_json_namespace(
        RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
        StoreJsonDecoderKind::RecallOwnerScopeBinding,
    ),
    typed_json_namespace(
        POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
        StoreJsonDecoderKind::PostTurnGovernanceBindingSnapshot,
    ),
    typed_json_namespace(
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
        StoreJsonDecoderKind::PostTurnGovernanceBindingRevisionIndex,
    ),
    typed_json_namespace(
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        StoreJsonDecoderKind::PostTurnGovernanceJob,
    ),
    typed_json_namespace(
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        StoreJsonDecoderKind::PostTurnGovernanceScopeIndex,
    ),
    typed_json_namespace(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        StoreJsonDecoderKind::MemoryMutationReceipt,
    ),
    typed_json_namespace(
        MEMORY_MUTATION_AUDIT_NAMESPACE,
        StoreJsonDecoderKind::MemoryMutationAudit,
    ),
    typed_json_namespace(
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
        StoreJsonDecoderKind::SubjectSoulLifecycleHead,
    ),
    typed_json_namespace(
        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
        StoreJsonDecoderKind::SubjectSoulRevisionMaterial,
    ),
    typed_json_namespace(
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
        StoreJsonDecoderKind::SubjectSoulScopeManifest,
    ),
    typed_json_namespace(
        SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
        StoreJsonDecoderKind::SubjectSoulGenerationTombstone,
    ),
    typed_json_namespace(
        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
        StoreJsonDecoderKind::RelationshipSourceConstitution,
    ),
    typed_json_namespace(
        RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
        StoreJsonDecoderKind::RelationshipSourceScopeManifest,
    ),
    typed_json_namespace(
        SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
        StoreJsonDecoderKind::SubjectSoulRelationshipProjection,
    ),
    typed_json_namespace(
        SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
        StoreJsonDecoderKind::SubjectSoulOperationResult,
    ),
    typed_json_namespace(
        RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
        StoreJsonDecoderKind::RelationshipSourceOperationResult,
    ),
    typed_json_namespace(
        PERCEPTION_EPISODE_NAMESPACE,
        StoreJsonDecoderKind::PerceptionEpisodeEvidence,
    ),
    typed_json_namespace(
        PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
        StoreJsonDecoderKind::PerceptionEpisodeTombstone,
    ),
    typed_json_namespace(
        PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
        StoreJsonDecoderKind::PerceptionSourceDependents,
    ),
    typed_json_namespace(
        PERCEPTION_TURN_TAINT_NAMESPACE,
        StoreJsonDecoderKind::PerceptionTurnTaint,
    ),
    typed_json_namespace(
        PERCEPTION_SOURCE_FENCE_NAMESPACE,
        StoreJsonDecoderKind::PerceptionSourceFence,
    ),
    typed_json_namespace(
        PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
        StoreJsonDecoderKind::PerceptionSourceAuthorization,
    ),
    typed_json_namespace(
        PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
        StoreJsonDecoderKind::PerceptionHistoricalAuthorization,
    ),
    typed_json_namespace(
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
        StoreJsonDecoderKind::PerceptionSourceRetentionBan,
    ),
    typed_json_namespace(
        PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
        StoreJsonDecoderKind::PerceptionSourceEpisodeCount,
    ),
    typed_json_namespace(
        bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE,
        StoreJsonDecoderKind::SubjectWorkingContinuity,
    ),
    typed_json_namespace(
        super::unified_transcript::CONVERSATION_META_NAMESPACE,
        StoreJsonDecoderKind::ConversationMeta,
    ),
    typed_json_namespace(
        super::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        StoreJsonDecoderKind::ConversationTranscriptTurnHeader,
    ),
    typed_json_namespace(
        super::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
        StoreJsonDecoderKind::ConversationTranscriptItem,
    ),
    typed_json_namespace(
        super::unified_transcript::GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
        StoreJsonDecoderKind::GatewayResponseTurnMap,
    ),
];

pub(crate) const STORE_BLOB_NAMESPACE_REGISTRY: &[StoreBlobNamespaceContract] = &[
    opaque_blob_namespace("state_fs"),
    StoreBlobNamespaceContract {
        namespace: GENERIC_SKILL_BLOB_NAMESPACE,
        decoder_kind: StoreBlobDecoderKind::GenericSkill,
    },
    opaque_blob_namespace("memory"),
    opaque_blob_namespace("daily"),
    StoreBlobNamespaceContract {
        namespace: PERCEPTION_MEDIA_NAMESPACE,
        decoder_kind: StoreBlobDecoderKind::PerceptionMediaEvidence,
    },
    StoreBlobNamespaceContract {
        namespace: super::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
        decoder_kind: StoreBlobDecoderKind::ConversationTranscriptBlob,
    },
];

const fn opaque_json_namespace(namespace: &'static str) -> StoreJsonNamespaceContract {
    StoreJsonNamespaceContract {
        namespace,
        decoder_kind: StoreJsonDecoderKind::OpaqueExisting,
    }
}

const fn typed_json_namespace(
    namespace: &'static str,
    decoder_kind: StoreJsonDecoderKind,
) -> StoreJsonNamespaceContract {
    StoreJsonNamespaceContract {
        namespace,
        decoder_kind,
    }
}

const fn subject_soul_json_namespace(namespace: &'static str) -> StoreJsonNamespaceContract {
    StoreJsonNamespaceContract {
        namespace,
        decoder_kind: StoreJsonDecoderKind::SubjectSoulOwnedDocument,
    }
}

const fn opaque_blob_namespace(namespace: &'static str) -> StoreBlobNamespaceContract {
    StoreBlobNamespaceContract {
        namespace,
        decoder_kind: StoreBlobDecoderKind::OpaqueExisting,
    }
}

pub(crate) fn store_json_namespaces() -> impl ExactSizeIterator<Item = &'static str> {
    STORE_JSON_NAMESPACE_REGISTRY
        .iter()
        .map(|contract| contract.namespace)
}

const SUBJECT_GLOBAL_SOUL_JSON_NAMESPACES: &[&str] = &[
    "self_model",
    "self_authored_core",
    "core_revision_ledger",
    "self_continuity",
    "relationship_portfolio",
    "relationship_topology",
    "autonomy_strategy",
    "autonomy_review",
    "inner_life",
    "felt_significance",
    "temperament_continuity",
    "inner_conflict",
    "mental_privacy",
    "private_doc",
    "private_garden",
    "outer_voice",
    "soul_turn_persona_evidence",
    bm_core::memory::SOUL_CONSTITUTIONAL_ROOT_NAMESPACE,
    bm_core::memory::SUBJECT_INWARD_RECORD_NAMESPACE,
    bm_core::memory::SUBJECT_RELATIONSHIP_OVERLAY_NAMESPACE,
];

pub(crate) fn is_subject_global_soul_json_namespace(namespace: &str) -> bool {
    SUBJECT_GLOBAL_SOUL_JSON_NAMESPACES.contains(&namespace)
}

pub(crate) fn is_subject_soul_protected_json_namespace(namespace: &str) -> bool {
    is_subject_global_soul_json_namespace(namespace)
        || matches!(
            namespace,
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
                | SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                | SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE
                | SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE
                | SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                | SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE
        )
}

pub(crate) fn is_relationship_source_protected_json_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE
            | RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE
            | RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE
    )
}

pub(crate) fn subject_soul_protected_json_namespaces() -> impl Iterator<Item = &'static str> {
    STORE_JSON_NAMESPACE_REGISTRY
        .iter()
        .map(|contract| contract.namespace)
        .filter(|namespace| {
            is_subject_soul_protected_json_namespace(namespace)
                || is_relationship_source_protected_json_namespace(namespace)
        })
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubjectSoulDurableOperationResultV1 {
    pub(crate) schema_version: u32,
    pub(crate) identity: MemoryMutationOperationIdentity,
    pub(crate) soul_id: String,
    pub(crate) committed_report: SubjectSoulMutationReportV1,
    pub(crate) content_digest: String,
}

/// Opaque even in the absence of a child result. Do not expose a private
/// owner address, its revision, or its lifecycle details on visual replay.
pub(crate) fn visual_owner_effect_digest(
    transaction_id: &str,
    result: Option<&SubjectSoulDurableOperationResultV1>,
) -> String {
    let mut hash = Sha256::new();
    hash.update(b"bm.visual-owner-effect.v1");
    hash.update(transaction_id.as_bytes());
    if let Some(result) = result {
        hash.update(result.content_digest.as_bytes());
    }
    format!("sha256:{:x}", hash.finalize())
}

pub(crate) fn composite_result_required_for(
    kind: bm_core::memory::MemoryMutationOperationKind,
) -> bool {
    use bm_core::memory::MemoryMutationOperationKind::*;
    matches!(kind, VisualMemoryWithdrawal | RetiredSubjectResidueErase)
}

pub(crate) fn validate_composite_result(
    receipt: &MemoryMutationReceipt,
    result: Option<&SubjectSoulDurableOperationResultV1>,
) -> Result<()> {
    use bm_core::memory::{
        MemoryMutationBusinessResult, MemoryMutationOperationKind, SubjectSoulLifecycleStateV1,
    };
    let invalid = || {
        Error::config_code(
            "memory_write_transaction_repair_required",
            "invalid_composite_owner_result",
        )
    };
    if let Some(result) = result {
        result.validate_contract().map_err(|_| invalid())?;
        if result.identity != receipt.identity
            || result.committed_report.transaction_id.as_deref() != Some(&receipt.transaction_id)
            || result.committed_report.durable_receipt_ref.as_deref()
                != Some(&receipt.audit_record_id)
        {
            return Err(invalid());
        }
    }
    match (&receipt.business_result, receipt.identity.operation_kind()) {
        (
            Some(MemoryMutationBusinessResult::VisualWithdrawal {
                owner_effect_digest,
                ..
            }),
            MemoryMutationOperationKind::VisualMemoryWithdrawal,
        ) if *owner_effect_digest
            == visual_owner_effect_digest(&receipt.transaction_id, result) =>
        {
            Ok(())
        }
        (
            Some(MemoryMutationBusinessResult::Erasure {
                erased,
                soul_result_digest,
                ..
            }),
            MemoryMutationOperationKind::RetiredSubjectResidueErase,
        ) if (erased.souls == 0 && result.is_none() && soul_result_digest.is_none())
            || (erased.souls == 1
                && result.is_some_and(|r| {
                    r.committed_report.state_after == SubjectSoulLifecycleStateV1::Deleted
                        && soul_result_digest
                            .as_deref()
                            .and_then(|d| d.strip_prefix("sha256:"))
                            == Some(r.content_digest.as_str())
                })) =>
        {
            Ok(())
        }
        _ => Err(invalid()),
    }
}

impl SubjectSoulDurableOperationResultV1 {
    pub(crate) fn new(
        identity: MemoryMutationOperationIdentity,
        soul_id: impl Into<String>,
        committed_report: SubjectSoulMutationReportV1,
    ) -> Result<Self> {
        let mut result = Self {
            schema_version: bm_core::memory::SUBJECT_SOUL_SCHEMA_VERSION,
            identity,
            soul_id: soul_id.into(),
            committed_report,
            content_digest: String::new(),
        };
        result.content_digest = result.canonical_content_digest()?;
        result.validate_contract()?;
        Ok(result)
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        self.identity.validate_contract()?;
        self.committed_report
            .validate_contract()
            .map_err(|error| Error::config("subject_soul_operation_result", error.to_string()))?;
        if self.schema_version != bm_core::memory::SUBJECT_SOUL_SCHEMA_VERSION
            || !canonical_nonempty(&self.soul_id)
            || !matches!(
                self.identity.operation_kind(),
                bm_core::memory::MemoryMutationOperationKind::SoulEvidence
                    | bm_core::memory::MemoryMutationOperationKind::SoulProvision
                    | bm_core::memory::MemoryMutationOperationKind::SoulRevision
                    | bm_core::memory::MemoryMutationOperationKind::SoulArchive
                    | bm_core::memory::MemoryMutationOperationKind::SoulRestore
                    | bm_core::memory::MemoryMutationOperationKind::SoulReset
                    | bm_core::memory::MemoryMutationOperationKind::SoulReseed
                    | bm_core::memory::MemoryMutationOperationKind::SoulDelete
                    | bm_core::memory::MemoryMutationOperationKind::RetiredSubjectResidueErase
                    | bm_core::memory::MemoryMutationOperationKind::VisualMemoryWithdrawal
                    | bm_core::memory::MemoryMutationOperationKind::ProceduralLifecycle
            )
            || self.committed_report.outcome != SubjectSoulMutationOutcomeV1::Committed
            || self.committed_report.replayed
            || self.content_digest.len() != 64
            || !self
                .content_digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || self.canonical_content_digest()? != self.content_digest
        {
            return Err(Error::config(
                "subject_soul_operation_result",
                "durable Subject Soul operation result is non-canonical",
            ));
        }
        Ok(())
    }

    fn canonical_content_digest(&self) -> Result<String> {
        let mut canonical = self.clone();
        canonical.content_digest.clear();
        let encoded = bm_core::compact_runtime::json::to_vec(&canonical)
            .map_err(|error| Error::config("subject_soul_operation_result", error.to_string()))?;
        let mut hasher = Sha256::new();
        hash_field(&mut hasher, b"subject_soul_durable_operation_result_v1");
        hash_field(&mut hasher, &encoded);
        Ok(format!("{:x}", hasher.finalize()))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct RelationshipSourceDurableOperationResultV1 {
    pub(crate) schema_version: u32,
    pub(crate) identity: MemoryMutationOperationIdentity,
    pub(crate) relationship_id: String,
    pub(crate) committed_report: RelationshipSourceControlReportV1,
    pub(crate) content_digest: String,
}

impl RelationshipSourceDurableOperationResultV1 {
    pub(crate) fn new(
        identity: MemoryMutationOperationIdentity,
        relationship_id: impl Into<String>,
        committed_report: RelationshipSourceControlReportV1,
    ) -> Result<Self> {
        let mut result = Self {
            schema_version: bm_core::memory::SUBJECT_SOUL_SCHEMA_VERSION,
            identity,
            relationship_id: relationship_id.into(),
            committed_report,
            content_digest: String::new(),
        };
        result.content_digest = result.canonical_content_digest()?;
        result.validate_contract()?;
        Ok(result)
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        self.identity.validate_contract()?;
        self.committed_report.validate_contract().map_err(|error| {
            Error::config("relationship_source_operation_result", error.to_string())
        })?;
        if self.schema_version != bm_core::memory::SUBJECT_SOUL_SCHEMA_VERSION
            || !canonical_nonempty(&self.relationship_id)
            || self.identity.operation_kind()
                != bm_core::memory::MemoryMutationOperationKind::RelationshipControl
            || self.committed_report.outcome != RelationshipSourceControlOutcomeV1::Committed
            || self.committed_report.replayed
            || self.content_digest.len() != 64
            || !self
                .content_digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || self.canonical_content_digest()? != self.content_digest
        {
            return Err(Error::config(
                "relationship_source_operation_result",
                "durable relationship operation result is non-canonical",
            ));
        }
        Ok(())
    }

    fn canonical_content_digest(&self) -> Result<String> {
        let mut canonical = self.clone();
        canonical.content_digest.clear();
        let encoded = bm_core::compact_runtime::json::to_vec(&canonical).map_err(|error| {
            Error::config("relationship_source_operation_result", error.to_string())
        })?;
        let mut hasher = Sha256::new();
        hash_field(
            &mut hasher,
            b"relationship_source_durable_operation_result_v1",
        );
        hash_field(&mut hasher, &encoded);
        Ok(format!("{:x}", hasher.finalize()))
    }
}

pub(crate) fn store_memory_space_archive_json_namespaces() -> impl Iterator<Item = &'static str> {
    store_json_namespaces().filter(|namespace| {
        !matches!(
            *namespace,
            super::compaction::CHECKPOINT
                | super::compaction::GOVERNANCE
                | super::platform::subject_authority::NAMESPACE
        ) && *namespace != super::procedural_selection::NAMESPACE
            && *namespace != PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE
            && *namespace != PERCEPTION_SOURCE_FENCE_NAMESPACE
            && *namespace != PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
            && *namespace != PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE
            && *namespace != bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE
            && *namespace != super::unified_transcript::GATEWAY_RESPONSE_TURN_MAP_NAMESPACE
            && !is_runtime_skill_protected_json_namespace(namespace)
            && !is_subject_soul_protected_json_namespace(namespace)
            && !is_relationship_source_protected_json_namespace(namespace)
    })
}

pub(crate) fn is_runtime_skill_protected_json_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        RUNTIME_SKILL_RECORD_NAMESPACE | RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
    )
}

#[cfg(any(
    test,
    feature = "nonproduction-replay-harness",
    feature = "sqlite-store"
))]
pub(crate) fn store_blob_namespaces() -> impl ExactSizeIterator<Item = &'static str> {
    STORE_BLOB_NAMESPACE_REGISTRY
        .iter()
        .map(|contract| contract.namespace)
}

pub(crate) fn classify_store_json_address(
    namespace: &str,
    key: &str,
) -> Result<StoreAddressAdmission<StoreJsonDecoderKind>> {
    require_store_address(namespace, key)?;
    match namespace {
        LEGACY_LONG_TERM_OWNER_NAMESPACE => Ok(StoreAddressAdmission::ForbiddenLegacy(
            StoreLegacyAddressKind::LongTermOwner,
        )),
        LEGACY_RUNTIME_SKILL_RECALL_MANIFEST_NAMESPACE => {
            Ok(StoreAddressAdmission::ForbiddenLegacy(
                StoreLegacyAddressKind::RuntimeSkillRecallManifest,
            ))
        }
        "relationship_constitution" => Ok(StoreAddressAdmission::ForbiddenLegacy(
            StoreLegacyAddressKind::MixedRelationshipConstitution,
        )),
        "session" => Ok(StoreAddressAdmission::ForbiddenLegacy(
            StoreLegacyAddressKind::LegacySession,
        )),
        "session_summary" => Ok(StoreAddressAdmission::ForbiddenLegacy(
            StoreLegacyAddressKind::LegacySessionSummary,
        )),
        "turn_ledger" => Ok(StoreAddressAdmission::ForbiddenLegacy(
            StoreLegacyAddressKind::LegacyTurnLedger,
        )),
        "turn_continuity_evidence" => Ok(StoreAddressAdmission::ForbiddenLegacy(
            StoreLegacyAddressKind::LegacyTurnContinuityEvidence,
        )),
        "active_work" => Ok(StoreAddressAdmission::ForbiddenLegacy(
            StoreLegacyAddressKind::LegacyActiveWork,
        )),
        "task" => Ok(StoreAddressAdmission::ForbiddenLegacy(
            StoreLegacyAddressKind::LegacyTask,
        )),
        "conversation_transcript_alias" => Ok(StoreAddressAdmission::ForbiddenLegacy(
            StoreLegacyAddressKind::LegacyConversationTranscriptAlias,
        )),
        "conversation_transcript" => Ok(StoreAddressAdmission::ForbiddenLegacy(
            StoreLegacyAddressKind::LegacyConversationTranscript,
        )),
        _ => Ok(STORE_JSON_NAMESPACE_REGISTRY
            .iter()
            .find(|contract| contract.namespace == namespace)
            .map_or(StoreAddressAdmission::Unknown, |contract| {
                StoreAddressAdmission::Active(contract.decoder_kind)
            })),
    }
}

pub(crate) fn admit_store_json_address(
    namespace: &str,
    key: &str,
    stage: &'static str,
) -> Result<StoreJsonDecoderKind> {
    match classify_store_json_address(namespace, key)? {
        StoreAddressAdmission::Active(decoder) => Ok(decoder),
        StoreAddressAdmission::ForbiddenLegacy(kind) => Err(Error::config(
            stage,
            format!("forbidden legacy json address {namespace}:{key} ({kind:?})"),
        )),
        StoreAddressAdmission::Unknown => Err(Error::config(
            stage,
            format!("unsupported json namespace {namespace}"),
        )),
    }
}

pub(crate) fn admit_store_json_document(
    namespace: &str,
    key: &str,
    value: &serde_json::Value,
    stage: &'static str,
) -> Result<StoreJsonDecoderKind> {
    let decoder = admit_store_json_address(namespace, key, stage)?;
    validate_store_json_value(decoder, namespace, key, value, stage)?;
    Ok(decoder)
}

fn validate_store_json_value(
    decoder: StoreJsonDecoderKind,
    namespace: &str,
    key: &str,
    value: &serde_json::Value,
    stage: &'static str,
) -> Result<()> {
    let invalid = |detail: String| Error::config(stage, format!("{key}: {detail}"));
    match decoder {
        StoreJsonDecoderKind::SubjectAuthority => {
            super::platform::subject_authority::validate(key, value)
        }
        StoreJsonDecoderKind::ConversationCompaction => {
            super::compaction::validate_document(namespace, key, value)
        }
        StoreJsonDecoderKind::OpaqueExisting => Ok(()),
        StoreJsonDecoderKind::SubjectWorkingContinuity => {
            let doc = decode_json::<bm_core::memory::SubjectWorkingContinuityV1>(value, invalid)?;
            doc.validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            let expected = bm_core::memory::subject_working_continuity_key(
                &doc.memory_space_id,
                &doc.mounted_subject_id,
            );
            if expected != key {
                return Err(invalid(
                    "subject working continuity key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::SubjectSoulOwnedDocument => {
            let document = decode_json::<SubjectSoulOwnedDocumentV1>(value, invalid)?;
            document
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if document.namespace != namespace
                || !is_subject_global_soul_json_namespace(&document.namespace)
                || document.physical_key != key
            {
                return Err(invalid(
                    "subject Soul owner envelope physical key mismatch".to_string(),
                ));
            }
            soul_layer::validate(&document).map_err(|error| invalid(error.to_string()))?;
            if namespace == "soul_turn_persona_evidence" {
                let evidence: bm_core::memory::GovernedTurnPersonaEvidenceV1 =
                    decode_json(&document.body, invalid)?;
                evidence
                    .validate_contract()
                    .map_err(|error| invalid(error.to_string()))?;
                if evidence.owner.memory_space_id != document.memory_space_id
                    || evidence.owner.subject_id != document.subject_id
                    || evidence.owner.soul_id != document.soul_id
                    || evidence.generation != document.generation
                    || !document.source_lineage.iter().any(|source| {
                        source.transcript().is_some_and(|source| {
                            source.memory_space_id == evidence.source.memory_space_id
                                && source.subject_id == evidence.source.mounted_subject_id
                                && source.channel_id == evidence.source.channel_id
                                && source.conversation_id == evidence.source.conversation_id
                                && source.turn_id == evidence.source.turn_id
                                && source.sequence == evidence.source_sequence
                                && source.canonical_turn_digest == evidence.canonical_turn_digest
                        })
                    })
                {
                    return Err(invalid(
                        "persona evidence lacks exact generation/source lineage".into(),
                    ));
                }
            }
            Ok(())
        }
        StoreJsonDecoderKind::PerceptionEpisodeEvidence
        | StoreJsonDecoderKind::PerceptionEpisodeTombstone
        | StoreJsonDecoderKind::PerceptionSourceDependents
        | StoreJsonDecoderKind::PerceptionTurnTaint
        | StoreJsonDecoderKind::PerceptionSourceFence
        | StoreJsonDecoderKind::PerceptionSourceAuthorization
        | StoreJsonDecoderKind::PerceptionHistoricalAuthorization
        | StoreJsonDecoderKind::PerceptionSourceRetentionBan
        | StoreJsonDecoderKind::PerceptionSourceEpisodeCount
        | StoreJsonDecoderKind::MemoryFacetIndex
        | StoreJsonDecoderKind::MemoryFacetPosting
        | StoreJsonDecoderKind::MemoryGraphNode
        | StoreJsonDecoderKind::MemoryGraphEdge
        | StoreJsonDecoderKind::MemoryGraphBacklink
        | StoreJsonDecoderKind::MemoryGraphRecallIndex
        | StoreJsonDecoderKind::MemoryGraphRevision
        | StoreJsonDecoderKind::MemoryGraphManifest
        | StoreJsonDecoderKind::MemoryGraphNodeMembership
        | StoreJsonDecoderKind::MemoryGraphEdgeMembership
        | StoreJsonDecoderKind::MemoryGraphBacklinkMembership
        | StoreJsonDecoderKind::GovernedEvidenceDocument
        | StoreJsonDecoderKind::GovernedEvidenceSourceRef
        | StoreJsonDecoderKind::GovernedEvidenceSourceClaimManifest
        | StoreJsonDecoderKind::AgentToolExperienceRevisionMaterial
        | StoreJsonDecoderKind::AgentToolExperienceOwnerHead
        | StoreJsonDecoderKind::AgentToolExperienceScopeManifest
        | StoreJsonDecoderKind::ProceduralFeedbackJob
        | StoreJsonDecoderKind::ProceduralProducerBinding
        | StoreJsonDecoderKind::ProceduralProducerHead
        | StoreJsonDecoderKind::ProceduralSourceDependents
        | StoreJsonDecoderKind::ProceduralSubjectValidity
        | StoreJsonDecoderKind::ProceduralSubjectInitialization
        | StoreJsonDecoderKind::ProceduralFeedbackScopeIndex
        | StoreJsonDecoderKind::ProceduralFeedbackApplicationLedger => {
            thick_plane_decoders::validate_thick_plane_decoder(decoder, key, value, invalid)
        }
        StoreJsonDecoderKind::GenericSkillMeta => {
            if !matches!(key, "order" | "disabled") {
                return Err(invalid(
                    "generic skill metadata only admits order or disabled".to_string(),
                ));
            }
            let names = bm_core::compact_runtime::json::from_value::<Vec<String>>(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
            if names.iter().any(|name| {
                name.trim().is_empty()
                    || name != name.trim()
                    || name.starts_with(LEGACY_RUNTIME_SKILL_KEY_PREFIX)
                    || name.starts_with(LEGACY_AGENT_TOOL_EXPERIENCE_KEY_PREFIX)
                    || name.contains(LEGACY_RUNTIME_SKILL_CONTENT_MARKER)
            }) {
                return Err(invalid(
                    "generic skill metadata must not contain runtime skill identity or markers"
                        .to_string(),
                ));
            }
            if names.iter().collect_btree_set().len() != names.len() {
                return Err(invalid(
                    "generic skill metadata names must be unique".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::LongTermControlRevision
        | StoreJsonDecoderKind::LongTermControlTombstone
        | StoreJsonDecoderKind::LongTermGovernancePolicy
        | StoreJsonDecoderKind::LongTermControlAudit => {
            validate_control_document(decoder, key, value, invalid)
        }
        StoreJsonDecoderKind::ControlPlaneScopeManifest => {
            let manifest = decode_json::<ControlPlaneScopeManifest>(value, invalid)?;
            validate_control_plane_manifest_structure(&manifest, key)
                .map_err(|error| invalid(error.to_string()))
        }
        StoreJsonDecoderKind::LongTermVersionMaterial => {
            let material = bm_core::compact_runtime::json::from_value::<
                LongTermMemoryVersionMaterial,
            >(value.clone())
            .map_err(|error| invalid(error.to_string()))?;
            if !material.validate_contract().accepted
                || long_term_version_material_key(
                    &material.memory_space_id,
                    &material.factual_owner_id,
                    &material.owner_ref,
                    material.owner_revision,
                )
                .ok()
                .as_deref()
                    != Some(key)
            {
                return Err(invalid(
                    "long-term material contract or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::LongTermHeadManifest => {
            let head = bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(
                value.clone(),
            )
            .map_err(|error| invalid(error.to_string()))?;
            if !head.validate_contract().accepted
                || long_term_version_head_key(
                    &head.memory_space_id,
                    &head.factual_owner_id,
                    &head.owner_ref,
                )
                .ok()
                .as_deref()
                    != Some(key)
            {
                return Err(invalid(
                    "long-term head contract or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::LongTermVersionScopeManifest => {
            let manifest = bm_core::compact_runtime::json::from_value::<
                LongTermMemoryVersionScopeManifest,
            >(value.clone())
            .map_err(|error| invalid(error.to_string()))?;
            let bindings_sorted = manifest
                .head_bindings
                .windows(2)
                .all(|pair| pair[0] < pair[1])
                && manifest
                    .transition_bindings
                    .windows(2)
                    .all(|pair| pair[0] < pair[1]);
            if manifest.schema_version != LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION
                || manifest.manifest_revision == 0
                || manifest.head_count as usize != manifest.head_bindings.len()
                || manifest.transition_count as usize != manifest.transition_bindings.len()
                || !bindings_sorted
                || long_term_version_scope_manifest_key(
                    &manifest.memory_space_id,
                    &manifest.factual_owner_id,
                )
                .ok()
                .as_deref()
                    != Some(key)
                || manifest.physical_key != key
            {
                return Err(invalid(
                    "long-term scope manifest structure or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::RuntimeSkillOwnerRecord => {
            let record = bm_core::compact_runtime::json::from_value::<RuntimeSkillOwnerRecord>(
                value.clone(),
            )
            .map_err(|error| invalid(error.to_string()))?;
            if !record.validate_contract().accepted || record.physical_key != key {
                return Err(invalid(
                    "runtime skill owner contract or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::RuntimeSkillScopeManifest => {
            let manifest = bm_core::compact_runtime::json::from_value::<RuntimeSkillScopeManifest>(
                value.clone(),
            )
            .map_err(|error| invalid(error.to_string()))?;
            if validate_runtime_skill_manifest_structure(&manifest, key).is_err() {
                return Err(invalid(
                    "runtime skill scope manifest structure or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::ConversationRecallManifest => {
            decode_recall::<ConversationRecallManifest>(key, value, invalid)
        }
        StoreJsonDecoderKind::ConversationTranscriptPageIndex => {
            decode_recall::<ConversationTranscriptPageIndex>(key, value, invalid)
        }
        StoreJsonDecoderKind::ConversationTranscriptAuxManifest => {
            decode_recall::<ConversationTranscriptAuxManifest>(key, value, invalid)
        }
        StoreJsonDecoderKind::ArchiveRecallAddress => {
            decode_recall::<ArchiveRecallAddress>(key, value, invalid)
        }
        StoreJsonDecoderKind::ContinuityCapsule => {
            super::StoredContinuityCapsule::decode(key, value)
                .map(|_| ())
                .map_err(|error| invalid(error.to_string()))
        }
        StoreJsonDecoderKind::ContinuityCapsuleScopeIndex => {
            decode_recall::<ContinuityCapsuleScopeIndex>(key, value, invalid)
        }
        StoreJsonDecoderKind::ActiveTaskRunByChatIndex => {
            decode_recall::<ActiveTaskRunByChatIndex>(key, value, invalid)
        }
        StoreJsonDecoderKind::TaskLearningByChatIndex => {
            decode_recall::<TaskLearningByChatIndex>(key, value, invalid)
        }
        StoreJsonDecoderKind::RecallOwnerScopeBinding => {
            let binding = decode_json::<RecallOwnerScopeBinding>(value, invalid)?;
            if binding.physical_key != key || binding.validate().is_err() {
                return Err(invalid(
                    "recall owner scope binding contract or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PostTurnGovernanceBindingSnapshot => {
            let snapshot = decode_json::<PostTurnGovernanceBindingSnapshotV1>(value, invalid)?;
            if snapshot.storage_key() != key || snapshot.validate().is_err() {
                return Err(invalid(
                    "post-turn governance binding snapshot contract or physical key mismatch"
                        .to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PostTurnGovernanceBindingRevisionIndex => {
            let index = decode_json::<PostTurnGovernanceBindingRevisionIndexV1>(value, invalid)?;
            if index.binding_id != key || index.validate().is_err() {
                return Err(invalid(
                    "post-turn governance binding revision index contract or physical key mismatch"
                        .to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PostTurnGovernanceJob => {
            let job = decode_json::<PostTurnGovernanceJob>(value, invalid)?;
            if job.job_id != key || job.identity.job_key() != key || job.validate().is_err() {
                return Err(invalid(
                    "post-turn governance job contract or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PostTurnGovernanceScopeIndex => {
            let index = decode_json::<PostTurnGovernanceScopeIndexV4>(value, invalid)?;
            if index.scope_index_key != key || index.validate().is_err() {
                return Err(invalid(
                    "post-turn governance scope index contract or physical key mismatch"
                        .to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::ProceduralSelectionAuthority => {
            let authority = decode_json::<super::procedural_selection::ProceduralSelectionAuthority>(
                value, invalid,
            )?;
            authority.validate(key)
        }
        StoreJsonDecoderKind::MemoryMutationReceipt => {
            let receipt = decode_json::<MemoryMutationReceipt>(value, invalid)?;
            receipt
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if receipt.identity.storage_key() != key {
                return Err(invalid(
                    "mutation receipt identity does not match its physical key".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::MemoryMutationAudit => {
            let audit = decode_json::<MemoryMutationAuditRecord>(value, invalid)?;
            audit
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if audit.audit_record_id != key {
                return Err(invalid(
                    "mutation audit identity does not match its physical key".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::SubjectSoulLifecycleHead => {
            let head = decode_json::<SubjectSoulLifecycleHeadV1>(value, invalid)?;
            head.validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if subject_soul_scope_key(&head.memory_space_id, &head.subject_id, &head.soul_id)
                .ok()
                .as_deref()
                != Some(key)
            {
                return Err(invalid(
                    "subject Soul lifecycle head physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::SubjectSoulRevisionMaterial => {
            let material = decode_json::<SubjectSoulRevisionMaterialV1>(value, invalid)?;
            material
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if subject_soul_revision_material_key(
                &material.memory_space_id,
                &material.subject_id,
                &material.soul_id,
                material.generation,
                material.revision,
            )
            .ok()
            .as_deref()
                != Some(key)
            {
                return Err(invalid(
                    "subject Soul revision material physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::SubjectSoulScopeManifest => {
            let manifest = decode_json::<SubjectSoulScopeManifestV1>(value, invalid)?;
            manifest
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if subject_soul_scope_key(
                &manifest.memory_space_id,
                &manifest.subject_id,
                &manifest.soul_id,
            )
            .ok()
            .as_deref()
                != Some(key)
            {
                return Err(invalid(
                    "subject Soul scope manifest physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::SubjectSoulGenerationTombstone => {
            let tombstone = decode_json::<SubjectSoulGenerationTombstoneV1>(value, invalid)?;
            tombstone
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if subject_soul_generation_tombstone_key(
                &tombstone.memory_space_id,
                &tombstone.subject_id,
                &tombstone.soul_id,
                tombstone.generation,
            )
            .ok()
            .as_deref()
                != Some(key)
            {
                return Err(invalid(
                    "subject Soul generation tombstone physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::RelationshipSourceConstitution => {
            let source = decode_json::<RelationshipSourceConstitutionV1>(value, invalid)?;
            source
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if relationship_source_revision_key(
                &source.memory_space_id,
                &source.relationship_id,
                source.revision,
            )
            .ok()
            .as_deref()
                != Some(key)
            {
                return Err(invalid(
                    "relationship source revision physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::RelationshipSourceScopeManifest => {
            let manifest = decode_json::<RelationshipSourceScopeManifestV1>(value, invalid)?;
            manifest
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if relationship_source_scope_key(&manifest.memory_space_id, &manifest.relationship_id)
                .ok()
                .as_deref()
                != Some(key)
            {
                return Err(invalid(
                    "relationship source scope manifest physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::SubjectSoulRelationshipProjection => {
            let projection = decode_json::<SubjectSoulRelationshipProjectionV1>(value, invalid)?;
            if projection.schema_version != bm_core::memory::SUBJECT_SOUL_SCHEMA_VERSION
                || projection.generation == 0
                || projection.soul_revision == 0
                || projection.relationship_source_revision == 0
                || !canonical_nonempty(&projection.memory_space_id)
                || !canonical_nonempty(&projection.subject_id)
                || !canonical_nonempty(&projection.soul_id)
                || !canonical_nonempty(&projection.relationship_id)
                || !canonical_nonempty(&projection.soul_material_digest)
                || !canonical_nonempty(&projection.relationship_source_digest)
                || !canonical_nonempty(&projection.content_digest)
                || projection
                    .inherited_postures
                    .windows(2)
                    .any(|window| window[0] >= window[1])
                || projection
                    .response_commitments
                    .windows(2)
                    .any(|window| window[0] >= window[1])
                || subject_soul_relationship_projection_key(
                    &projection.memory_space_id,
                    &projection.subject_id,
                    &projection.soul_id,
                    &projection.relationship_id,
                    projection.generation,
                )
                .ok()
                .as_deref()
                    != Some(key)
            {
                return Err(invalid(
                    "subject Soul relationship projection contract or physical key mismatch"
                        .to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::SubjectSoulOperationResult => {
            let result = decode_json::<SubjectSoulDurableOperationResultV1>(value, invalid)?;
            result
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if result.identity.storage_key() != key {
                return Err(invalid(
                    "Subject Soul durable operation result physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::RelationshipSourceOperationResult => {
            let result = decode_json::<RelationshipSourceDurableOperationResultV1>(value, invalid)?;
            result
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if result.identity.storage_key() != key {
                return Err(invalid(
                    "relationship durable operation result physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::ConversationMeta
        | StoreJsonDecoderKind::ConversationTranscriptTurnHeader
        | StoreJsonDecoderKind::ConversationTranscriptItem
        | StoreJsonDecoderKind::GatewayResponseTurnMap => {
            super::unified_transcript::validate_unified_transcript_json(
                decoder, key, value, invalid,
            )
        }
    }
}

fn decode_json<T: DeserializeOwned>(
    value: &serde_json::Value,
    invalid: impl Fn(String) -> Error,
) -> Result<T> {
    bm_core::compact_runtime::json::from_value::<T>(value.clone())
        .map_err(|error| invalid(error.to_string()))
}

#[cfg_attr(feature = "target-esp", allow(dead_code))]
fn require_exact_object_fields(
    value: &serde_json::Value,
    fields: &[&str],
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    require_object_fields(value, fields, &[], invalid)
}

fn require_object_fields(
    value: &serde_json::Value,
    required: &[&str],
    optional: &[&str],
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid("typed document must be a JSON object".to_string()))?;
    let required = required.iter().copied().collect_btree_set();
    let allowed = required
        .iter()
        .copied()
        .chain(optional.iter().copied())
        .collect_btree_set();
    let actual = object.keys().map(String::as_str).collect_btree_set();
    if !required.is_subset(&actual) || !actual.is_subset(&allowed) {
        return Err(invalid(format!(
            "typed document fields differ from exact schema; required={required:?}; actual={actual:?}"
        )));
    }
    Ok(())
}

fn canonical_nonempty(value: &str) -> bool {
    !value.trim().is_empty() && value == value.trim()
}

fn validate_control_document(
    decoder: StoreJsonDecoderKind,
    key: &str,
    value: &serde_json::Value,
    invalid: impl Fn(String) -> Error + Copy,
) -> Result<()> {
    let (memory_space_id, logical_key) = match decoder {
        StoreJsonDecoderKind::LongTermControlRevision => {
            let revision = decode_json::<LongTermMemoryControlRevision>(value, invalid)?;
            revision
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            (revision.memory_space_id, revision.revision_id)
        }
        StoreJsonDecoderKind::LongTermControlTombstone => {
            let tombstone = decode_json::<LongTermMemoryTombstone>(value, invalid)?;
            tombstone
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            (tombstone.memory_space_id, tombstone.record_id)
        }
        StoreJsonDecoderKind::LongTermGovernancePolicy => {
            require_object_fields(
                value,
                &[
                    "schema_version",
                    "policy_revision",
                    "memory_space_id",
                    "policy_id",
                    "kind",
                    "selector",
                    "reason",
                    "created_at",
                    "updated_at",
                ],
                &["duration", "expires_at"],
                invalid,
            )?;
            let policy = decode_json::<MemoryLongTermGovernancePolicy>(value, invalid)?;
            policy
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            (policy.memory_space_id, policy.policy_id)
        }
        StoreJsonDecoderKind::LongTermControlAudit => {
            require_object_fields(
                value,
                &[
                    "schema_version",
                    "event_id",
                    "transaction_id",
                    "operation",
                    "effects",
                    "reason",
                    "factual_owner_id",
                    "created_at",
                ],
                &["actor_subject_id", "memory_space_id"],
                invalid,
            )?;
            let audit = decode_json::<LongTermMemoryControlAuditEvent>(value, invalid)?;
            let memory_space_id = audit.memory_space_id.clone().ok_or_else(|| {
                invalid("long-term control audit is missing memory-space ownership".to_string())
            })?;
            let mut canonical = audit.clone();
            canonical
                .bind_canonical_event_id()
                .map_err(|error| invalid(error.to_string()))?;
            if audit.schema_version != LONG_TERM_CONTROL_SCHEMA_VERSION
                || !canonical_nonempty(&audit.transaction_id)
                || !canonical_nonempty(&audit.reason)
                || !canonical_nonempty(&audit.factual_owner_id)
                || audit.factual_owner_id != memory_space_id
                || audit.created_at == 0
                || canonical.event_id != audit.event_id
                || audit.effects.is_empty()
                || audit.effects.windows(2).any(|pair| pair[0] >= pair[1])
                || audit.effects.iter().any(|effect| match effect {
                    ControlEffectRef::Revision {
                        factual_owner_id, ..
                    }
                    | ControlEffectRef::Tombstone {
                        factual_owner_id, ..
                    }
                    | ControlEffectRef::Policy {
                        factual_owner_id, ..
                    } => factual_owner_id != &audit.factual_owner_id,
                })
            {
                return Err(invalid(
                    "long-term control audit structure is invalid".to_string(),
                ));
            }
            (memory_space_id, audit.event_id)
        }
        _ => {
            return Err(invalid(
                "unsupported control-plane decoder kind".to_string(),
            ));
        }
    };
    let namespace = match decoder {
        StoreJsonDecoderKind::LongTermControlRevision => LONG_TERM_CONTROL_REVISION_NAMESPACE,
        StoreJsonDecoderKind::LongTermControlTombstone => LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        StoreJsonDecoderKind::LongTermGovernancePolicy => LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
        StoreJsonDecoderKind::LongTermControlAudit => LONG_TERM_CONTROL_AUDIT_NAMESPACE,
        _ => unreachable!("control decoder filtered above"),
    };
    if scoped_long_term_control_storage_key(&memory_space_id, namespace, &logical_key)
        .ok()
        .as_deref()
        != Some(key)
    {
        return Err(invalid(
            "control-plane physical key is not canonical".to_string(),
        ));
    }
    Ok(())
}

fn validate_control_plane_manifest_structure(
    manifest: &ControlPlaneScopeManifest,
    key: &str,
) -> Result<()> {
    let expected_key =
        control_plane_scope_manifest_key(&manifest.memory_space_id, &manifest.mounted_subject_id)?;
    let canonical_entries = manifest.entries.windows(2).all(|pair| pair[0] < pair[1])
        && manifest.entries.iter().all(|entry| {
            canonical_nonempty(&entry.namespace)
                && canonical_nonempty(&entry.key)
                && is_sha256_digest(&entry.content_sha256)
        });
    if manifest.schema_version != CONTROL_PLANE_SCOPE_MANIFEST_SCHEMA_VERSION
        || manifest.revision == 0
        || manifest.physical_key != key
        || expected_key != key
        || manifest.entry_count != manifest.entries.len()
        || !canonical_entries
        || manifest.entries_digest
            != control_plane_scope_manifest_digest(
                manifest.revision,
                &manifest.memory_space_id,
                &manifest.mounted_subject_id,
                &manifest.entries,
            )?
    {
        return Err(Error::config(
            "control_plane_scope_manifest",
            "control-plane manifest structure or physical key mismatch",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;

mod namespace_validators;
#[allow(unused_imports)]
pub(crate) use self::namespace_validators::classify_store_blob_address;
#[allow(unused_imports)]
use self::namespace_validators::control_plane_scope_manifest_digest;
#[allow(unused_imports)]
pub use self::namespace_validators::control_plane_scope_manifest_key;
#[allow(unused_imports)]
use self::namespace_validators::decode_recall;
#[allow(unused_imports)]
use self::namespace_validators::digest_fields;
#[allow(unused_imports)]
use self::namespace_validators::governed_evidence_source_claim_binding_digest;
#[allow(unused_imports)]
use self::namespace_validators::governed_evidence_source_claim_closure_digest;
#[allow(unused_imports)]
use self::namespace_validators::governed_evidence_source_claim_keys_digest;
#[allow(unused_imports)]
pub use self::namespace_validators::governed_evidence_source_claim_manifest_key;
#[allow(unused_imports)]
use self::namespace_validators::hash_field;
#[allow(unused_imports)]
use self::namespace_validators::is_sha256_digest;
#[allow(unused_imports)]
use self::namespace_validators::json_sha256;
#[allow(unused_imports)]
use self::namespace_validators::legacy_runtime_skill_marker_matches;
#[allow(unused_imports)]
pub use self::namespace_validators::recall_owner_scope_binding_key;
#[allow(unused_imports)]
use self::namespace_validators::require_scope_component;
#[allow(unused_imports)]
use self::namespace_validators::require_store_address;
#[allow(unused_imports)]
use self::namespace_validators::runtime_skill_manifest_bindings_digest;
#[allow(unused_imports)]
use self::namespace_validators::validate_evidence_claim_manifest_structure;
#[allow(unused_imports)]
pub use self::namespace_validators::validate_governed_evidence_source_claim_scope_closure;
#[allow(unused_imports)]
use self::namespace_validators::validate_runtime_skill_manifest_structure;
#[allow(unused_imports)]
pub use self::namespace_validators::ControlPlaneScopeEntry;
#[allow(unused_imports)]
pub use self::namespace_validators::ControlPlaneScopeManifest;
#[allow(unused_imports)]
pub use self::namespace_validators::GovernedEvidenceOwnerClaimBinding;
#[allow(unused_imports)]
pub use self::namespace_validators::GovernedEvidenceSourceClaimManifest;
#[allow(unused_imports)]
pub use self::namespace_validators::RecallOwnerScopeBinding;
#[allow(unused_imports)]
use self::namespace_validators::CONTROL_PLANE_SCOPE_MANIFEST_DIGEST_DOMAIN;
#[allow(unused_imports)]
use self::namespace_validators::CONTROL_PLANE_SCOPE_MANIFEST_KEY_DOMAIN;
#[allow(unused_imports)]
pub use self::namespace_validators::CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE;
#[allow(unused_imports)]
pub use self::namespace_validators::CONTROL_PLANE_SCOPE_MANIFEST_SCHEMA_VERSION;
#[allow(unused_imports)]
use self::namespace_validators::GOVERNED_EVIDENCE_SOURCE_CLAIM_BINDING_DIGEST_DOMAIN;
#[allow(unused_imports)]
use self::namespace_validators::GOVERNED_EVIDENCE_SOURCE_CLAIM_CLOSURE_DIGEST_DOMAIN;
#[allow(unused_imports)]
use self::namespace_validators::GOVERNED_EVIDENCE_SOURCE_CLAIM_KEYS_DIGEST_DOMAIN;
#[allow(unused_imports)]
use self::namespace_validators::GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_KEY_DOMAIN;
#[allow(unused_imports)]
pub use self::namespace_validators::GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE;
#[allow(unused_imports)]
pub use self::namespace_validators::GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_SCHEMA_VERSION;
#[allow(unused_imports)]
use self::namespace_validators::RECALL_OWNER_SCOPE_BINDING_DIGEST_DOMAIN;
#[allow(unused_imports)]
use self::namespace_validators::RECALL_OWNER_SCOPE_BINDING_KEY_DOMAIN;
#[allow(unused_imports)]
pub use self::namespace_validators::RECALL_OWNER_SCOPE_BINDING_NAMESPACE;
#[allow(unused_imports)]
pub use self::namespace_validators::RECALL_OWNER_SCOPE_BINDING_SCHEMA_VERSION;

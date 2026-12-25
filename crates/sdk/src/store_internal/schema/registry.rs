use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StoreNamespaceOwnerDomain {
    SubjectGlobalSoul,
    SubjectSoulGovernance,
    RelationshipSourceGovernance,
    SubjectAuthority,
    ConversationCompaction,
    RuntimeSkill,
    AgentToolExperience,
    ProceduralFeedback,
    ProceduralSelection,
    PostTurnGovernance,
    SubjectWorkingContinuity,
    MutationOperation,
    MemoryGraph,
    MemoryFacet,
    LongTermControl,
    LongTermControlManifest,
    LongTermVersion,
    GovernedEvidence,
    UnifiedTranscript,
    TranscriptQueryAndRecall,
    Perception,
    RuntimeAndContinuity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StoreArchiveDocumentPolicy {
    LocalProtected,
    LocalProtectedScopedRead,
    ByMutationOperationKind,
    PrivateArchiveOnly,
    PerDocumentPrivacyClass,
    PublicClosure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ArchiveEventDisclosurePolicy {
    ProtectedLocalOnly,
    ByMutationOperationKind,
    PrivateArchiveOnly,
    PublicUnlessGovernedOwnerRemoved,
    PublicUnlessRemovedByAddress,
    PublicAlways,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ScopedReplacePreservePolicy {
    FollowProtected,
    AlwaysPreserveLocal,
    PreserveWhenOmitted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StoreJsonNamespaceContract {
    pub namespace: &'static str,
    pub decoder_kind: StoreJsonDecoderKind,
    pub owner_domain: StoreNamespaceOwnerDomain,
    pub archive_document_policy: StoreArchiveDocumentPolicy,
    pub event_disclosure_policy: ArchiveEventDisclosurePolicy,
    pub scoped_replace_preserve: ScopedReplacePreservePolicy,
    pub requires_read_set_precondition: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StoreBlobNamespaceContract {
    pub namespace: &'static str,
    pub decoder_kind: StoreBlobDecoderKind,
    pub owner_domain: StoreNamespaceOwnerDomain,
    pub archive_document_policy: StoreArchiveDocumentPolicy,
    pub event_disclosure_policy: ArchiveEventDisclosurePolicy,
}

const fn json_ns(
    namespace: &'static str,
    decoder_kind: StoreJsonDecoderKind,
    owner_domain: StoreNamespaceOwnerDomain,
    archive_document_policy: StoreArchiveDocumentPolicy,
    event_disclosure_policy: ArchiveEventDisclosurePolicy,
    scoped_replace_preserve: ScopedReplacePreservePolicy,
    requires_read_set_precondition: bool,
) -> StoreJsonNamespaceContract {
    StoreJsonNamespaceContract {
        namespace,
        decoder_kind,
        owner_domain,
        archive_document_policy,
        event_disclosure_policy,
        scoped_replace_preserve,
        requires_read_set_precondition,
    }
}

const fn subject_global_soul_ns(namespace: &'static str) -> StoreJsonNamespaceContract {
    json_ns(
        namespace,
        StoreJsonDecoderKind::SubjectSoulOwnedDocument,
        StoreNamespaceOwnerDomain::SubjectGlobalSoul,
        StoreArchiveDocumentPolicy::LocalProtected,
        ArchiveEventDisclosurePolicy::ProtectedLocalOnly,
        ScopedReplacePreservePolicy::FollowProtected,
        false,
    )
}

const fn local_protected_ns(
    namespace: &'static str,
    decoder_kind: StoreJsonDecoderKind,
    owner_domain: StoreNamespaceOwnerDomain,
    requires_read_set_precondition: bool,
) -> StoreJsonNamespaceContract {
    json_ns(
        namespace,
        decoder_kind,
        owner_domain,
        StoreArchiveDocumentPolicy::LocalProtected,
        ArchiveEventDisclosurePolicy::ProtectedLocalOnly,
        ScopedReplacePreservePolicy::FollowProtected,
        requires_read_set_precondition,
    )
}

const fn local_protected_scoped_read_ns(
    namespace: &'static str,
    decoder_kind: StoreJsonDecoderKind,
    owner_domain: StoreNamespaceOwnerDomain,
    requires_read_set_precondition: bool,
) -> StoreJsonNamespaceContract {
    json_ns(
        namespace,
        decoder_kind,
        owner_domain,
        StoreArchiveDocumentPolicy::LocalProtectedScopedRead,
        ArchiveEventDisclosurePolicy::ProtectedLocalOnly,
        ScopedReplacePreservePolicy::FollowProtected,
        requires_read_set_precondition,
    )
}

const fn private_archive_ns(
    namespace: &'static str,
    decoder_kind: StoreJsonDecoderKind,
    owner_domain: StoreNamespaceOwnerDomain,
    scoped_replace_preserve: ScopedReplacePreservePolicy,
    requires_read_set_precondition: bool,
) -> StoreJsonNamespaceContract {
    json_ns(
        namespace,
        decoder_kind,
        owner_domain,
        StoreArchiveDocumentPolicy::PrivateArchiveOnly,
        ArchiveEventDisclosurePolicy::PrivateArchiveOnly,
        scoped_replace_preserve,
        requires_read_set_precondition,
    )
}

const fn public_ns(
    namespace: &'static str,
    decoder_kind: StoreJsonDecoderKind,
    owner_domain: StoreNamespaceOwnerDomain,
    event_disclosure_policy: ArchiveEventDisclosurePolicy,
    requires_read_set_precondition: bool,
) -> StoreJsonNamespaceContract {
    json_ns(
        namespace,
        decoder_kind,
        owner_domain,
        StoreArchiveDocumentPolicy::PublicClosure,
        event_disclosure_policy,
        ScopedReplacePreservePolicy::FollowProtected,
        requires_read_set_precondition,
    )
}

const fn blob_ns(
    namespace: &'static str,
    decoder_kind: StoreBlobDecoderKind,
    owner_domain: StoreNamespaceOwnerDomain,
    archive_document_policy: StoreArchiveDocumentPolicy,
    event_disclosure_policy: ArchiveEventDisclosurePolicy,
) -> StoreBlobNamespaceContract {
    StoreBlobNamespaceContract {
        namespace,
        decoder_kind,
        owner_domain,
        archive_document_policy,
        event_disclosure_policy,
    }
}

use ArchiveEventDisclosurePolicy as EvPol;
use ScopedReplacePreservePolicy as Pres;
use StoreArchiveDocumentPolicy as DocPol;
use StoreJsonDecoderKind as JDec;
use StoreNamespaceOwnerDomain as Dom;

pub(crate) const STORE_JSON_NAMESPACE_REGISTRY: &[StoreJsonNamespaceContract] = &[
    public_ns(
        "skill_meta",
        JDec::GenericSkillMeta,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        false,
    ),
    public_ns(
        "execution_state",
        JDec::OpaqueExisting,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        false,
    ),
    public_ns(
        "long_term_extraction_state",
        JDec::OpaqueExisting,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        false,
    ),
    subject_global_soul_ns("self_model"),
    subject_global_soul_ns("self_authored_core"),
    subject_global_soul_ns("core_revision_ledger"),
    subject_global_soul_ns("self_continuity"),
    subject_global_soul_ns("relationship_portfolio"),
    subject_global_soul_ns("relationship_topology"),
    public_ns(
        "world_sense",
        JDec::OpaqueExisting,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        false,
    ),
    subject_global_soul_ns("outer_voice"),
    subject_global_soul_ns("soul_turn_persona_evidence"),
    subject_global_soul_ns("autonomy_strategy"),
    subject_global_soul_ns("autonomy_review"),
    subject_global_soul_ns("inner_life"),
    subject_global_soul_ns("felt_significance"),
    subject_global_soul_ns("temperament_continuity"),
    subject_global_soul_ns("inner_conflict"),
    subject_global_soul_ns("mental_privacy"),
    subject_global_soul_ns("private_doc"),
    subject_global_soul_ns(bm_core::memory::SOUL_CONSTITUTIONAL_ROOT_NAMESPACE),
    subject_global_soul_ns(bm_core::memory::SUBJECT_INWARD_RECORD_NAMESPACE),
    subject_global_soul_ns(bm_core::memory::SUBJECT_RELATIONSHIP_OVERLAY_NAMESPACE),
    local_protected_ns(
        super::super::platform::subject_authority::NAMESPACE,
        JDec::SubjectAuthority,
        Dom::SubjectAuthority,
        false,
    ),
    local_protected_ns(
        super::super::compaction::CHECKPOINT,
        JDec::ConversationCompaction,
        Dom::ConversationCompaction,
        true,
    ),
    local_protected_ns(
        super::super::compaction::GOVERNANCE,
        JDec::ConversationCompaction,
        Dom::ConversationCompaction,
        true,
    ),
    private_archive_ns(
        "conversation_transcript_attr",
        JDec::OpaqueExisting,
        Dom::TranscriptQueryAndRecall,
        Pres::FollowProtected,
        false,
    ),
    private_archive_ns(
        "conversation_transcript_derived_ref",
        JDec::OpaqueExisting,
        Dom::TranscriptQueryAndRecall,
        Pres::FollowProtected,
        false,
    ),
    private_archive_ns(
        crate::store_internal::transcript_query::TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
        JDec::OpaqueExisting,
        Dom::TranscriptQueryAndRecall,
        Pres::FollowProtected,
        false,
    ),
    private_archive_ns(
        crate::store_internal::transcript_query::TRANSCRIPT_CATALOG_STATE_NAMESPACE,
        JDec::OpaqueExisting,
        Dom::TranscriptQueryAndRecall,
        Pres::FollowProtected,
        false,
    ),
    private_archive_ns(
        crate::store_internal::message_index::NAMESPACE,
        JDec::OpaqueExisting,
        Dom::TranscriptQueryAndRecall,
        Pres::FollowProtected,
        false,
    ),
    private_archive_ns(
        crate::store_internal::transcript_query::TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
        JDec::OpaqueExisting,
        Dom::TranscriptQueryAndRecall,
        Pres::PreserveWhenOmitted,
        false,
    ),
    public_ns(
        MEMORY_GRAPH_NODE_NAMESPACE,
        JDec::MemoryGraphNode,
        Dom::MemoryGraph,
        EvPol::PublicUnlessGovernedOwnerRemoved,
        false,
    ),
    public_ns(
        MEMORY_GRAPH_EDGE_NAMESPACE,
        JDec::MemoryGraphEdge,
        Dom::MemoryGraph,
        EvPol::PublicUnlessGovernedOwnerRemoved,
        false,
    ),
    public_ns(
        MEMORY_GRAPH_BACKLINK_NAMESPACE,
        JDec::MemoryGraphBacklink,
        Dom::MemoryGraph,
        EvPol::PublicUnlessGovernedOwnerRemoved,
        false,
    ),
    public_ns(
        MEMORY_GRAPH_INDEX_NAMESPACE,
        JDec::MemoryGraphRecallIndex,
        Dom::MemoryGraph,
        EvPol::PublicUnlessGovernedOwnerRemoved,
        false,
    ),
    public_ns(
        MEMORY_GRAPH_REVISION_NAMESPACE,
        JDec::MemoryGraphRevision,
        Dom::MemoryGraph,
        EvPol::PublicUnlessGovernedOwnerRemoved,
        false,
    ),
    public_ns(
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        JDec::MemoryGraphManifest,
        Dom::MemoryGraph,
        EvPol::PublicUnlessGovernedOwnerRemoved,
        true,
    ),
    public_ns(
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        JDec::MemoryGraphNodeMembership,
        Dom::MemoryGraph,
        EvPol::PublicUnlessGovernedOwnerRemoved,
        false,
    ),
    public_ns(
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        JDec::MemoryGraphEdgeMembership,
        Dom::MemoryGraph,
        EvPol::PublicUnlessGovernedOwnerRemoved,
        false,
    ),
    public_ns(
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        JDec::MemoryGraphBacklinkMembership,
        Dom::MemoryGraph,
        EvPol::PublicUnlessGovernedOwnerRemoved,
        false,
    ),
    json_ns(
        MEMORY_FACET_INDEX_NAMESPACE,
        JDec::MemoryFacetIndex,
        Dom::MemoryFacet,
        DocPol::PerDocumentPrivacyClass,
        EvPol::PublicUnlessGovernedOwnerRemoved,
        Pres::FollowProtected,
        true,
    ),
    public_ns(
        MEMORY_FACET_POSTING_NAMESPACE,
        JDec::MemoryFacetPosting,
        Dom::MemoryFacet,
        EvPol::PublicUnlessGovernedOwnerRemoved,
        true,
    ),
    public_ns(
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        JDec::LongTermControlRevision,
        Dom::LongTermControl,
        EvPol::PublicUnlessRemovedByAddress,
        true,
    ),
    public_ns(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        JDec::LongTermControlTombstone,
        Dom::LongTermControl,
        EvPol::PublicUnlessRemovedByAddress,
        true,
    ),
    public_ns(
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
        JDec::LongTermGovernancePolicy,
        Dom::LongTermControl,
        EvPol::PublicUnlessRemovedByAddress,
        true,
    ),
    public_ns(
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
        JDec::LongTermControlAudit,
        Dom::LongTermControl,
        EvPol::PublicUnlessRemovedByAddress,
        true,
    ),
    public_ns(
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
        JDec::ControlPlaneScopeManifest,
        Dom::LongTermControlManifest,
        EvPol::PublicUnlessRemovedByAddress,
        true,
    ),
    json_ns(
        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        JDec::LongTermVersionMaterial,
        Dom::LongTermVersion,
        DocPol::PerDocumentPrivacyClass,
        EvPol::PublicUnlessRemovedByAddress,
        Pres::FollowProtected,
        true,
    ),
    public_ns(
        LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        JDec::LongTermHeadManifest,
        Dom::LongTermVersion,
        EvPol::PublicUnlessRemovedByAddress,
        true,
    ),
    public_ns(
        LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        JDec::LongTermVersionScopeManifest,
        Dom::LongTermVersion,
        EvPol::PublicUnlessRemovedByAddress,
        true,
    ),
    json_ns(
        "governed_evidence_documents",
        JDec::GovernedEvidenceDocument,
        Dom::GovernedEvidence,
        DocPol::PerDocumentPrivacyClass,
        EvPol::PrivateArchiveOnly,
        Pres::FollowProtected,
        true,
    ),
    public_ns(
        "governed_evidence_source_refs",
        JDec::GovernedEvidenceSourceRef,
        Dom::GovernedEvidence,
        EvPol::PrivateArchiveOnly,
        true,
    ),
    public_ns(
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
        JDec::GovernedEvidenceSourceClaimManifest,
        Dom::GovernedEvidence,
        EvPol::PrivateArchiveOnly,
        true,
    ),
    public_ns(
        "continuity_capsule",
        JDec::ContinuityCapsule,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        false,
    ),
    subject_global_soul_ns("private_garden"),
    public_ns(
        "remind_at",
        JDec::OpaqueExisting,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        false,
    ),
    public_ns(
        "task_run",
        JDec::OpaqueExisting,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        false,
    ),
    public_ns(
        "task_artifact",
        JDec::OpaqueExisting,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        false,
    ),
    public_ns(
        "task_learning",
        JDec::OpaqueExisting,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        false,
    ),
    local_protected_ns(
        RUNTIME_SKILL_RECORD_NAMESPACE,
        JDec::RuntimeSkillOwnerRecord,
        Dom::RuntimeSkill,
        true,
    ),
    local_protected_ns(
        RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        JDec::RuntimeSkillScopeManifest,
        Dom::RuntimeSkill,
        true,
    ),
    local_protected_scoped_read_ns(
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        JDec::AgentToolExperienceRevisionMaterial,
        Dom::AgentToolExperience,
        true,
    ),
    local_protected_scoped_read_ns(
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        JDec::AgentToolExperienceOwnerHead,
        Dom::AgentToolExperience,
        true,
    ),
    local_protected_scoped_read_ns(
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
        JDec::AgentToolExperienceScopeManifest,
        Dom::AgentToolExperience,
        true,
    ),
    local_protected_scoped_read_ns(
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        JDec::ProceduralFeedbackJob,
        Dom::ProceduralFeedback,
        false,
    ),
    local_protected_scoped_read_ns(
        PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
        JDec::ProceduralProducerBinding,
        Dom::ProceduralFeedback,
        true,
    ),
    local_protected_scoped_read_ns(
        PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
        JDec::ProceduralProducerHead,
        Dom::ProceduralFeedback,
        true,
    ),
    local_protected_scoped_read_ns(
        PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
        JDec::ProceduralSubjectValidity,
        Dom::ProceduralFeedback,
        false,
    ),
    local_protected_scoped_read_ns(
        PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
        JDec::ProceduralSubjectInitialization,
        Dom::ProceduralFeedback,
        false,
    ),
    local_protected_scoped_read_ns(
        PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
        JDec::ProceduralSourceDependents,
        Dom::ProceduralFeedback,
        false,
    ),
    local_protected_ns(
        super::super::procedural_selection::NAMESPACE,
        JDec::ProceduralSelectionAuthority,
        Dom::ProceduralSelection,
        false,
    ),
    local_protected_scoped_read_ns(
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
        JDec::ProceduralFeedbackScopeIndex,
        Dom::ProceduralFeedback,
        false,
    ),
    local_protected_scoped_read_ns(
        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
        JDec::ProceduralFeedbackApplicationLedger,
        Dom::ProceduralFeedback,
        false,
    ),
    private_archive_ns(
        CONVERSATION_RECALL_MANIFEST_NAMESPACE,
        JDec::ConversationRecallManifest,
        Dom::TranscriptQueryAndRecall,
        Pres::FollowProtected,
        true,
    ),
    private_archive_ns(
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
        JDec::ConversationTranscriptPageIndex,
        Dom::TranscriptQueryAndRecall,
        Pres::FollowProtected,
        false,
    ),
    private_archive_ns(
        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
        JDec::ConversationTranscriptAuxManifest,
        Dom::TranscriptQueryAndRecall,
        Pres::FollowProtected,
        false,
    ),
    public_ns(
        ARCHIVE_RECALL_ADDRESS_NAMESPACE,
        JDec::ArchiveRecallAddress,
        Dom::TranscriptQueryAndRecall,
        EvPol::PublicAlways,
        true,
    ),
    public_ns(
        CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE,
        JDec::ContinuityCapsuleScopeIndex,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        true,
    ),
    public_ns(
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
        JDec::ActiveTaskRunByChatIndex,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        true,
    ),
    public_ns(
        TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
        JDec::TaskLearningByChatIndex,
        Dom::RuntimeAndContinuity,
        EvPol::PublicAlways,
        true,
    ),
    public_ns(
        RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
        JDec::RecallOwnerScopeBinding,
        Dom::RuntimeAndContinuity,
        EvPol::PrivateArchiveOnly,
        true,
    ),
    local_protected_ns(
        POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
        JDec::PostTurnGovernanceBindingSnapshot,
        Dom::PostTurnGovernance,
        true,
    ),
    local_protected_ns(
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
        JDec::PostTurnGovernanceBindingRevisionIndex,
        Dom::PostTurnGovernance,
        true,
    ),
    local_protected_ns(
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        JDec::PostTurnGovernanceJob,
        Dom::PostTurnGovernance,
        true,
    ),
    local_protected_ns(
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        JDec::PostTurnGovernanceScopeIndex,
        Dom::PostTurnGovernance,
        true,
    ),
    json_ns(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        JDec::MemoryMutationReceipt,
        Dom::MutationOperation,
        DocPol::ByMutationOperationKind,
        EvPol::ByMutationOperationKind,
        Pres::FollowProtected,
        true,
    ),
    json_ns(
        MEMORY_MUTATION_AUDIT_NAMESPACE,
        JDec::MemoryMutationAudit,
        Dom::MutationOperation,
        DocPol::ByMutationOperationKind,
        EvPol::ByMutationOperationKind,
        Pres::FollowProtected,
        true,
    ),
    local_protected_ns(
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
        JDec::SubjectSoulLifecycleHead,
        Dom::SubjectSoulGovernance,
        true,
    ),
    local_protected_ns(
        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
        JDec::SubjectSoulRevisionMaterial,
        Dom::SubjectSoulGovernance,
        true,
    ),
    local_protected_ns(
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
        JDec::SubjectSoulScopeManifest,
        Dom::SubjectSoulGovernance,
        true,
    ),
    local_protected_ns(
        SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
        JDec::SubjectSoulGenerationTombstone,
        Dom::SubjectSoulGovernance,
        true,
    ),
    local_protected_ns(
        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
        JDec::RelationshipSourceConstitution,
        Dom::RelationshipSourceGovernance,
        true,
    ),
    local_protected_ns(
        RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
        JDec::RelationshipSourceScopeManifest,
        Dom::RelationshipSourceGovernance,
        true,
    ),
    local_protected_ns(
        SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
        JDec::SubjectSoulRelationshipProjection,
        Dom::SubjectSoulGovernance,
        true,
    ),
    local_protected_ns(
        SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
        JDec::SubjectSoulOperationResult,
        Dom::SubjectSoulGovernance,
        true,
    ),
    local_protected_ns(
        RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
        JDec::RelationshipSourceOperationResult,
        Dom::RelationshipSourceGovernance,
        true,
    ),
    private_archive_ns(
        PERCEPTION_EPISODE_NAMESPACE,
        JDec::PerceptionEpisodeEvidence,
        Dom::Perception,
        Pres::FollowProtected,
        false,
    ),
    local_protected_ns(
        PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
        JDec::PerceptionEpisodeTombstone,
        Dom::Perception,
        false,
    ),
    private_archive_ns(
        PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
        JDec::PerceptionSourceDependents,
        Dom::Perception,
        Pres::FollowProtected,
        false,
    ),
    private_archive_ns(
        PERCEPTION_TURN_TAINT_NAMESPACE,
        JDec::PerceptionTurnTaint,
        Dom::Perception,
        Pres::AlwaysPreserveLocal,
        false,
    ),
    local_protected_ns(
        PERCEPTION_SOURCE_FENCE_NAMESPACE,
        JDec::PerceptionSourceFence,
        Dom::Perception,
        false,
    ),
    local_protected_ns(
        PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
        JDec::PerceptionSourceAuthorization,
        Dom::Perception,
        false,
    ),
    private_archive_ns(
        PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
        JDec::PerceptionHistoricalAuthorization,
        Dom::Perception,
        Pres::FollowProtected,
        false,
    ),
    local_protected_ns(
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
        JDec::PerceptionSourceRetentionBan,
        Dom::Perception,
        false,
    ),
    private_archive_ns(
        PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
        JDec::PerceptionSourceEpisodeCount,
        Dom::Perception,
        Pres::FollowProtected,
        false,
    ),
    local_protected_ns(
        bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE,
        JDec::SubjectWorkingContinuity,
        Dom::SubjectWorkingContinuity,
        false,
    ),
    private_archive_ns(
        super::super::unified_transcript::CONVERSATION_META_NAMESPACE,
        JDec::ConversationMeta,
        Dom::UnifiedTranscript,
        Pres::FollowProtected,
        false,
    ),
    private_archive_ns(
        super::super::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        JDec::ConversationTranscriptTurnHeader,
        Dom::UnifiedTranscript,
        Pres::FollowProtected,
        false,
    ),
    private_archive_ns(
        super::super::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
        JDec::ConversationTranscriptItem,
        Dom::UnifiedTranscript,
        Pres::FollowProtected,
        false,
    ),
    local_protected_ns(
        super::super::unified_transcript::GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
        JDec::GatewayResponseTurnMap,
        Dom::UnifiedTranscript,
        false,
    ),
];

pub(crate) const STORE_BLOB_NAMESPACE_REGISTRY: &[StoreBlobNamespaceContract] = &[
    blob_ns(
        "state_fs",
        StoreBlobDecoderKind::OpaqueExisting,
        Dom::RuntimeAndContinuity,
        DocPol::PublicClosure,
        EvPol::PublicAlways,
    ),
    blob_ns(
        GENERIC_SKILL_BLOB_NAMESPACE,
        StoreBlobDecoderKind::GenericSkill,
        Dom::RuntimeAndContinuity,
        DocPol::PublicClosure,
        EvPol::PublicAlways,
    ),
    blob_ns(
        "memory",
        StoreBlobDecoderKind::OpaqueExisting,
        Dom::RuntimeAndContinuity,
        DocPol::PublicClosure,
        EvPol::PublicAlways,
    ),
    blob_ns(
        "daily",
        StoreBlobDecoderKind::OpaqueExisting,
        Dom::RuntimeAndContinuity,
        DocPol::PublicClosure,
        EvPol::PublicAlways,
    ),
    blob_ns(
        PERCEPTION_MEDIA_NAMESPACE,
        StoreBlobDecoderKind::PerceptionMediaEvidence,
        Dom::Perception,
        DocPol::PrivateArchiveOnly,
        EvPol::PrivateArchiveOnly,
    ),
    blob_ns(
        super::super::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
        StoreBlobDecoderKind::ConversationTranscriptBlob,
        Dom::UnifiedTranscript,
        DocPol::PrivateArchiveOnly,
        EvPol::PrivateArchiveOnly,
    ),
];

pub(crate) fn lookup_json_namespace_contract(
    namespace: &str,
) -> Option<&'static StoreJsonNamespaceContract> {
    STORE_JSON_NAMESPACE_REGISTRY
        .iter()
        .find(|contract| contract.namespace == namespace)
}

pub(crate) fn lookup_blob_namespace_contract(
    namespace: &str,
) -> Option<&'static StoreBlobNamespaceContract> {
    STORE_BLOB_NAMESPACE_REGISTRY
        .iter()
        .find(|contract| contract.namespace == namespace)
}

#[cfg(any(
    test,
    feature = "nonproduction-replay-harness",
    feature = "sqlite-store"
))]
pub(crate) fn store_json_namespaces() -> impl ExactSizeIterator<Item = &'static str> {
    STORE_JSON_NAMESPACE_REGISTRY
        .iter()
        .map(|contract| contract.namespace)
}

pub(crate) fn is_subject_global_soul_json_namespace(namespace: &str) -> bool {
    lookup_json_namespace_contract(namespace)
        .is_some_and(|c| c.owner_domain == Dom::SubjectGlobalSoul)
}

pub(crate) fn is_subject_soul_protected_json_namespace(namespace: &str) -> bool {
    lookup_json_namespace_contract(namespace).is_some_and(|c| {
        matches!(
            c.owner_domain,
            Dom::SubjectGlobalSoul | Dom::SubjectSoulGovernance
        )
    })
}

pub(crate) fn is_relationship_source_protected_json_namespace(namespace: &str) -> bool {
    lookup_json_namespace_contract(namespace)
        .is_some_and(|c| c.owner_domain == Dom::RelationshipSourceGovernance)
}

pub(crate) fn is_memory_graph_json_namespace(namespace: &str) -> bool {
    lookup_json_namespace_contract(namespace).is_some_and(|c| c.owner_domain == Dom::MemoryGraph)
}

pub(crate) fn is_long_term_control_json_namespace(namespace: &str) -> bool {
    lookup_json_namespace_contract(namespace)
        .is_some_and(|c| c.owner_domain == Dom::LongTermControl)
}

pub(crate) fn requires_read_set_precondition(namespace: &str) -> bool {
    lookup_json_namespace_contract(namespace).is_some_and(|c| c.requires_read_set_precondition)
}

pub(crate) fn subject_soul_protected_json_namespaces() -> impl Iterator<Item = &'static str> {
    STORE_JSON_NAMESPACE_REGISTRY
        .iter()
        .filter(|c| {
            matches!(
                c.owner_domain,
                Dom::SubjectGlobalSoul
                    | Dom::SubjectSoulGovernance
                    | Dom::RelationshipSourceGovernance
            )
        })
        .map(|c| c.namespace)
}

pub(crate) fn store_memory_space_archive_json_namespaces() -> impl Iterator<Item = &'static str> {
    STORE_JSON_NAMESPACE_REGISTRY
        .iter()
        .filter(|c| c.archive_document_policy != DocPol::LocalProtected)
        .map(|c| c.namespace)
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

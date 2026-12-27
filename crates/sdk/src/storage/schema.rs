//! Store v37 schema identity and single-source namespace metadata registry.
//!
//! Covers 110 JSON namespaces (retiring `memory_mutation_audits`) and 6 Blob namespaces.

#[cfg(not(feature = "target-esp"))]
use bm_core::memory::{
    LONG_TERM_CONTROL_AUDIT_NAMESPACE, LONG_TERM_CONTROL_REVISION_NAMESPACE,
    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
    MEMORY_FACET_INDEX_NAMESPACE, MEMORY_FACET_POSTING_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE, MEMORY_MUTATION_RECEIPT_NAMESPACE,
    POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE, SOUL_CONSTITUTIONAL_ROOT_NAMESPACE,
    SUBJECT_INWARD_RECORD_NAMESPACE, SUBJECT_RELATIONSHIP_OVERLAY_NAMESPACE,
    SUBJECT_WORKING_CONTINUITY_NAMESPACE,
};

pub const STORE_SCHEMA_ID: &str = "beetle_memory_store_schema";
pub const STORE_SCHEMA_VERSION: u32 = 37;

#[cfg(not(feature = "target-esp"))]
mod registry {
    use super::*;

    pub(crate) const SUBJECT_AUTHORITY_NAMESPACE: &str = "subject_authority_root";
    pub(crate) const COMPACTION_CHECKPOINT_NAMESPACE: &str = "conversation_compaction_checkpoint";
    pub(crate) const COMPACTION_GOVERNANCE_NAMESPACE: &str =
        "conversation_compaction_governance_source";
    pub(crate) const TRANSCRIPT_CATALOG_HEAD_NAMESPACE: &str = "conversation_catalog_heads";
    pub(crate) const TRANSCRIPT_CATALOG_STATE_NAMESPACE: &str = "conversation_catalog_states";
    pub(crate) const MESSAGE_INDEX_NAMESPACE: &str = "conversation_message_index";
    pub(crate) const TRANSCRIPT_QUERY_KEYRING_NAMESPACE: &str =
        "conversation_transcript_query_keyring_private";
    pub(crate) const CONVERSATION_META_NAMESPACE: &str = "conversation_meta";
    pub(crate) const CONVERSATION_TRANSCRIPT_TURN_NAMESPACE: &str = "conversation_transcript_turn";
    pub(crate) const CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE: &str = "conversation_transcript_item";
    pub(crate) const CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE: &str = "conversation_transcript_blob";
    pub(crate) const GATEWAY_RESPONSE_TURN_MAP_NAMESPACE: &str = "gateway_response_turn_map";
    pub(crate) const PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE: &str =
        "procedural_selection_authorities_private";
    pub(crate) const GENERIC_SKILL_BLOB_NAMESPACE: &str = "skills";
    pub(crate) const PERCEPTION_MEDIA_NAMESPACE: &str = "perception_media_evidence";

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(crate) enum NamespaceOwnerDomain {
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
    pub(crate) enum ArchiveDocumentPolicy {
        LocalProtected,
        LocalProtectedScopedRead,
        ByMutationOperationKind,
        PrivateArchiveOnly,
        PerDocumentPrivacyClass,
        PublicClosure,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(crate) enum ScopedReplacePreservePolicy {
        FollowProtected,
        AlwaysPreserveLocal,
        PreserveWhenOmitted,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct JsonNamespaceSpec {
        pub namespace: &'static str,
        pub domain: NamespaceOwnerDomain,
        pub archive_policy: ArchiveDocumentPolicy,
        pub preserve_policy: ScopedReplacePreservePolicy,
        pub event_private_only: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct BlobNamespaceSpec {
        pub namespace: &'static str,
        pub domain: NamespaceOwnerDomain,
        pub archive_policy: ArchiveDocumentPolicy,
    }

    use ArchiveDocumentPolicy as DocPol;
    use NamespaceOwnerDomain as Dom;
    use ScopedReplacePreservePolicy as Pres;

    const fn spec(
        namespace: &'static str,
        domain: Dom,
        archive_policy: DocPol,
        preserve_policy: Pres,
    ) -> JsonNamespaceSpec {
        JsonNamespaceSpec {
            namespace,
            domain,
            archive_policy,
            preserve_policy,
            event_private_only: false,
        }
    }

    const fn spec_priv_ev(
        namespace: &'static str,
        domain: Dom,
        archive_policy: DocPol,
        preserve_policy: Pres,
    ) -> JsonNamespaceSpec {
        JsonNamespaceSpec {
            namespace,
            domain,
            archive_policy,
            preserve_policy,
            event_private_only: true,
        }
    }

    const fn soul(ns: &'static str) -> JsonNamespaceSpec {
        spec(
            ns,
            Dom::SubjectGlobalSoul,
            DocPol::LocalProtected,
            Pres::FollowProtected,
        )
    }

    const fn soul_gov(ns: &'static str) -> JsonNamespaceSpec {
        spec(
            ns,
            Dom::SubjectSoulGovernance,
            DocPol::LocalProtected,
            Pres::FollowProtected,
        )
    }

    const fn rel_gov(ns: &'static str) -> JsonNamespaceSpec {
        spec(
            ns,
            Dom::RelationshipSourceGovernance,
            DocPol::LocalProtected,
            Pres::FollowProtected,
        )
    }

    const fn prot(ns: &'static str, domain: Dom) -> JsonNamespaceSpec {
        spec(ns, domain, DocPol::LocalProtected, Pres::FollowProtected)
    }

    const fn prot_sr(ns: &'static str, domain: Dom) -> JsonNamespaceSpec {
        spec(
            ns,
            domain,
            DocPol::LocalProtectedScopedRead,
            Pres::FollowProtected,
        )
    }

    const fn priv_arch(ns: &'static str, domain: Dom, preserve: Pres) -> JsonNamespaceSpec {
        spec(ns, domain, DocPol::PrivateArchiveOnly, preserve)
    }

    const fn pub_ns(ns: &'static str, domain: Dom) -> JsonNamespaceSpec {
        spec(ns, domain, DocPol::PublicClosure, Pres::FollowProtected)
    }

    const fn blob(ns: &'static str, domain: Dom, archive_policy: DocPol) -> BlobNamespaceSpec {
        BlobNamespaceSpec {
            namespace: ns,
            domain,
            archive_policy,
        }
    }

    /// Complete registry of all 110 Store v37 JSON namespaces.
    pub(crate) const JSON_NAMESPACES: &[JsonNamespaceSpec] = &[
        // Runtime & Continuity (13)
        pub_ns("skill_meta", Dom::RuntimeAndContinuity),
        pub_ns("execution_state", Dom::RuntimeAndContinuity),
        pub_ns("long_term_extraction_state", Dom::RuntimeAndContinuity),
        pub_ns("world_sense", Dom::RuntimeAndContinuity),
        pub_ns("continuity_capsule", Dom::RuntimeAndContinuity),
        pub_ns("remind_at", Dom::RuntimeAndContinuity),
        pub_ns("task_run", Dom::RuntimeAndContinuity),
        pub_ns("task_artifact", Dom::RuntimeAndContinuity),
        pub_ns("task_learning", Dom::RuntimeAndContinuity),
        pub_ns(
            "continuity_capsule_scope_indexes",
            Dom::RuntimeAndContinuity,
        ),
        pub_ns("active_task_run_by_chat_indexes", Dom::RuntimeAndContinuity),
        pub_ns("task_learning_by_chat_indexes", Dom::RuntimeAndContinuity),
        spec_priv_ev(
            "recall_owner_scope_bindings",
            Dom::RuntimeAndContinuity,
            DocPol::PublicClosure,
            Pres::FollowProtected,
        ),
        // Subject Global Soul (20)
        soul("self_model"),
        soul("self_authored_core"),
        soul("core_revision_ledger"),
        soul("self_continuity"),
        soul("relationship_portfolio"),
        soul("relationship_topology"),
        soul("outer_voice"),
        soul("soul_turn_persona_evidence"),
        soul("autonomy_strategy"),
        soul("autonomy_review"),
        soul("inner_life"),
        soul("felt_significance"),
        soul("temperament_continuity"),
        soul("inner_conflict"),
        soul("mental_privacy"),
        soul("private_doc"),
        soul("private_garden"),
        soul(SOUL_CONSTITUTIONAL_ROOT_NAMESPACE),
        soul(SUBJECT_INWARD_RECORD_NAMESPACE),
        soul(SUBJECT_RELATIONSHIP_OVERLAY_NAMESPACE),
        // Subject Soul Governance (6)
        soul_gov("subject_soul_lifecycle_heads"),
        soul_gov("subject_soul_revision_materials"),
        soul_gov("subject_soul_scope_manifests"),
        soul_gov("subject_soul_generation_tombstones"),
        soul_gov("subject_soul_relationship_projections"),
        soul_gov("subject_soul_operation_results"),
        // Relationship Source Governance (3)
        rel_gov("relationship_source_constitutions"),
        rel_gov("relationship_source_scope_manifests"),
        rel_gov("relationship_source_operation_results"),
        // Subject Authority (1)
        prot(SUBJECT_AUTHORITY_NAMESPACE, Dom::SubjectAuthority),
        // Conversation Compaction (2)
        prot(COMPACTION_CHECKPOINT_NAMESPACE, Dom::ConversationCompaction),
        prot(COMPACTION_GOVERNANCE_NAMESPACE, Dom::ConversationCompaction),
        // Transcript Query & Recall (10)
        priv_arch(
            "conversation_transcript_attr",
            Dom::TranscriptQueryAndRecall,
            Pres::FollowProtected,
        ),
        priv_arch(
            "conversation_transcript_derived_ref",
            Dom::TranscriptQueryAndRecall,
            Pres::FollowProtected,
        ),
        priv_arch(
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            Dom::TranscriptQueryAndRecall,
            Pres::FollowProtected,
        ),
        priv_arch(
            TRANSCRIPT_CATALOG_STATE_NAMESPACE,
            Dom::TranscriptQueryAndRecall,
            Pres::FollowProtected,
        ),
        priv_arch(
            MESSAGE_INDEX_NAMESPACE,
            Dom::TranscriptQueryAndRecall,
            Pres::FollowProtected,
        ),
        priv_arch(
            TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
            Dom::TranscriptQueryAndRecall,
            Pres::PreserveWhenOmitted,
        ),
        priv_arch(
            "conversation_recall_manifests",
            Dom::TranscriptQueryAndRecall,
            Pres::FollowProtected,
        ),
        priv_arch(
            "conversation_transcript_pages",
            Dom::TranscriptQueryAndRecall,
            Pres::FollowProtected,
        ),
        priv_arch(
            "conversation_transcript_aux_manifests",
            Dom::TranscriptQueryAndRecall,
            Pres::FollowProtected,
        ),
        pub_ns("archive_recall_addresses", Dom::TranscriptQueryAndRecall),
        // Memory Graph (9)
        pub_ns(MEMORY_GRAPH_NODE_NAMESPACE, Dom::MemoryGraph),
        pub_ns(MEMORY_GRAPH_EDGE_NAMESPACE, Dom::MemoryGraph),
        pub_ns(MEMORY_GRAPH_BACKLINK_NAMESPACE, Dom::MemoryGraph),
        pub_ns(MEMORY_GRAPH_INDEX_NAMESPACE, Dom::MemoryGraph),
        pub_ns(MEMORY_GRAPH_REVISION_NAMESPACE, Dom::MemoryGraph),
        pub_ns(MEMORY_GRAPH_MANIFEST_NAMESPACE, Dom::MemoryGraph),
        pub_ns(MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, Dom::MemoryGraph),
        pub_ns(MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, Dom::MemoryGraph),
        pub_ns(MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, Dom::MemoryGraph),
        // Memory Facet (2)
        spec(
            MEMORY_FACET_INDEX_NAMESPACE,
            Dom::MemoryFacet,
            DocPol::PerDocumentPrivacyClass,
            Pres::FollowProtected,
        ),
        pub_ns(MEMORY_FACET_POSTING_NAMESPACE, Dom::MemoryFacet),
        // Long-Term Control & Manifest (5)
        pub_ns(LONG_TERM_CONTROL_REVISION_NAMESPACE, Dom::LongTermControl),
        pub_ns(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, Dom::LongTermControl),
        pub_ns(LONG_TERM_GOVERNANCE_POLICY_NAMESPACE, Dom::LongTermControl),
        pub_ns(LONG_TERM_CONTROL_AUDIT_NAMESPACE, Dom::LongTermControl),
        pub_ns(
            "control_plane_scope_manifests",
            Dom::LongTermControlManifest,
        ),
        // Long-Term Version (3)
        spec(
            "long_term_version_materials",
            Dom::LongTermVersion,
            DocPol::PerDocumentPrivacyClass,
            Pres::FollowProtected,
        ),
        pub_ns("long_term_head_manifests", Dom::LongTermVersion),
        pub_ns("long_term_version_scope_manifests", Dom::LongTermVersion),
        // Governed Evidence (3)
        spec_priv_ev(
            "governed_evidence_documents",
            Dom::GovernedEvidence,
            DocPol::PerDocumentPrivacyClass,
            Pres::FollowProtected,
        ),
        spec_priv_ev(
            "governed_evidence_source_refs",
            Dom::GovernedEvidence,
            DocPol::PublicClosure,
            Pres::FollowProtected,
        ),
        spec_priv_ev(
            "governed_evidence_source_claim_manifests",
            Dom::GovernedEvidence,
            DocPol::PublicClosure,
            Pres::FollowProtected,
        ),
        // Runtime Skill (2)
        prot("runtime_skill_records", Dom::RuntimeSkill),
        prot("runtime_skill_scope_manifests", Dom::RuntimeSkill),
        // Agent Tool Experience (3)
        prot_sr(
            "agent_tool_experience_revision_materials",
            Dom::AgentToolExperience,
        ),
        prot_sr(
            "agent_tool_experience_owner_heads",
            Dom::AgentToolExperience,
        ),
        prot_sr(
            "agent_tool_experience_scope_manifests",
            Dom::AgentToolExperience,
        ),
        // Procedural Feedback (8) & Procedural Selection (1)
        prot_sr("procedural_feedback_jobs", Dom::ProceduralFeedback),
        prot_sr("procedural_producer_bindings", Dom::ProceduralFeedback),
        prot_sr("procedural_producer_heads", Dom::ProceduralFeedback),
        prot_sr("procedural_subject_validity_roots", Dom::ProceduralFeedback),
        prot_sr(
            "procedural_subject_initializations",
            Dom::ProceduralFeedback,
        ),
        prot_sr("procedural_source_dependents", Dom::ProceduralFeedback),
        prot_sr("procedural_feedback_scope_indexes", Dom::ProceduralFeedback),
        prot_sr(
            "procedural_feedback_application_ledgers",
            Dom::ProceduralFeedback,
        ),
        prot(
            PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
            Dom::ProceduralSelection,
        ),
        // Post-Turn Governance (4)
        prot(
            POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
            Dom::PostTurnGovernance,
        ),
        prot(
            POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
            Dom::PostTurnGovernance,
        ),
        prot(POST_TURN_GOVERNANCE_JOB_NAMESPACE, Dom::PostTurnGovernance),
        prot(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            Dom::PostTurnGovernance,
        ),
        // Mutation Operation Receipt (1 - single-record idempotency, no audit mirror)
        spec(
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
            Dom::MutationOperation,
            DocPol::ByMutationOperationKind,
            Pres::FollowProtected,
        ),
        // Perception (9)
        priv_arch(
            "perception_episodes",
            Dom::Perception,
            Pres::FollowProtected,
        ),
        prot("perception_episode_tombstones", Dom::Perception),
        priv_arch(
            "perception_source_dependents",
            Dom::Perception,
            Pres::FollowProtected,
        ),
        priv_arch(
            "perception_turn_taints",
            Dom::Perception,
            Pres::AlwaysPreserveLocal,
        ),
        prot("perception_source_fences", Dom::Perception),
        prot("perception_source_authorizations", Dom::Perception),
        priv_arch(
            "perception_historical_authorizations",
            Dom::Perception,
            Pres::FollowProtected,
        ),
        prot("perception_source_retention_bans", Dom::Perception),
        priv_arch(
            "perception_source_episode_counts",
            Dom::Perception,
            Pres::FollowProtected,
        ),
        // Subject Working Continuity (1)
        prot(
            SUBJECT_WORKING_CONTINUITY_NAMESPACE,
            Dom::SubjectWorkingContinuity,
        ),
        // Unified Transcript (4)
        priv_arch(
            CONVERSATION_META_NAMESPACE,
            Dom::UnifiedTranscript,
            Pres::FollowProtected,
        ),
        priv_arch(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            Dom::UnifiedTranscript,
            Pres::FollowProtected,
        ),
        priv_arch(
            CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
            Dom::UnifiedTranscript,
            Pres::FollowProtected,
        ),
        prot(GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, Dom::UnifiedTranscript),
    ];

    /// Complete registry of all 6 Store v37 Blob namespaces.
    pub(crate) const BLOB_NAMESPACES: &[BlobNamespaceSpec] = &[
        blob("state_fs", Dom::RuntimeAndContinuity, DocPol::PublicClosure),
        blob(
            GENERIC_SKILL_BLOB_NAMESPACE,
            Dom::RuntimeAndContinuity,
            DocPol::PublicClosure,
        ),
        blob("memory", Dom::RuntimeAndContinuity, DocPol::PublicClosure),
        blob("daily", Dom::RuntimeAndContinuity, DocPol::PublicClosure),
        blob(
            PERCEPTION_MEDIA_NAMESPACE,
            Dom::Perception,
            DocPol::PrivateArchiveOnly,
        ),
        blob(
            CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
            Dom::UnifiedTranscript,
            DocPol::PrivateArchiveOnly,
        ),
    ];

    pub(crate) fn lookup_json_namespace(namespace: &str) -> Option<&'static JsonNamespaceSpec> {
        JSON_NAMESPACES.iter().find(|s| s.namespace == namespace)
    }

    pub(crate) fn lookup_blob_namespace(namespace: &str) -> Option<&'static BlobNamespaceSpec> {
        BLOB_NAMESPACES.iter().find(|s| s.namespace == namespace)
    }

    pub(crate) fn is_subject_global_soul_namespace(namespace: &str) -> bool {
        lookup_json_namespace(namespace).is_some_and(|s| s.domain == Dom::SubjectGlobalSoul)
    }

    pub(crate) fn is_soul_protected_namespace(namespace: &str) -> bool {
        lookup_json_namespace(namespace).is_some_and(|s| {
            matches!(
                s.domain,
                Dom::SubjectGlobalSoul | Dom::SubjectSoulGovernance
            )
        })
    }

    /// Subset of Soul governance namespaces that `WritePrivilege::RelationshipGovernance`
    /// may atomically refresh when updating a relationship source constitution.
    pub(crate) fn is_soul_projection_refresh_namespace(namespace: &str) -> bool {
        matches!(
            namespace,
            "subject_soul_lifecycle_heads"
                | "subject_soul_scope_manifests"
                | "subject_soul_relationship_projections"
        )
    }

    /// Immutable/append-only Soul and Relationship root/result namespaces that may NEVER be
    /// deleted by normal write transactions (including `RelationshipGovernance` / `SoulGovernance`).
    pub(crate) fn is_non_deletable_soul_or_relationship_root(namespace: &str) -> bool {
        matches!(
            namespace,
            "subject_soul_lifecycle_heads"
                | "subject_soul_scope_manifests"
                | "subject_soul_generation_tombstones"
                | "subject_soul_operation_results"
                | "relationship_source_constitutions"
                | "relationship_source_scope_manifests"
                | "relationship_source_operation_results"
        )
    }

    pub(crate) fn is_relationship_protected_namespace(namespace: &str) -> bool {
        lookup_json_namespace(namespace)
            .is_some_and(|s| s.domain == Dom::RelationshipSourceGovernance)
    }

    pub(crate) fn is_subject_authority_namespace(namespace: &str) -> bool {
        namespace == SUBJECT_AUTHORITY_NAMESPACE
    }

    impl ArchiveDocumentPolicy {
        pub(crate) const fn is_archive_eligible(self) -> bool {
            !matches!(self, Self::LocalProtected | Self::LocalProtectedScopedRead)
        }

        pub(crate) const fn requires_private_archive(self) -> bool {
            matches!(
                self,
                Self::PrivateArchiveOnly | Self::PerDocumentPrivacyClass
            )
        }
    }

    pub(crate) fn archive_json_namespaces() -> impl Iterator<Item = &'static str> {
        JSON_NAMESPACES
            .iter()
            .filter(|s| s.archive_policy.is_archive_eligible())
            .map(|s| s.namespace)
    }

    pub(crate) fn archive_blob_namespaces() -> impl Iterator<Item = &'static str> {
        BLOB_NAMESPACES
            .iter()
            .filter(|s| s.archive_policy.is_archive_eligible())
            .map(|s| s.namespace)
    }
}

#[cfg(not(feature = "target-esp"))]
pub(crate) use registry::*;

pub(crate) mod governed_indexes;

mod long_term_sources;

pub mod perception_memory;

mod visual_long_term;

mod autonomy_cadence;
mod governance_yield_and_subject_discovery;
mod working_continuity_and_batch;

pub(crate) use long_term_sources::LongTermControlAuthorization;

use long_term_sources::LongTermSourceContext;

use std::cell::RefCell;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use std::fmt::Write as _;

use std::hash::{Hash, Hasher};

use std::path::PathBuf;

use std::sync::atomic::{AtomicU8, Ordering};

use std::sync::{Arc, Mutex, Weak};

use std::time::{SystemTime, UNIX_EPOCH};

use crate::store_internal::agent_tool_experience::{
    combine_agent_tool_experience_plans, AgentToolExperienceStoreMutationPlanV1,
};

use crate::store_internal::merge_json_preconditions;

use crate::store_internal::recall_index::{
    decode_typed_recall_index, ActiveTaskRunByChatIndex, ArchiveRecallAddress,
    ContinuityCapsuleScopeIndex, ConversationRecallManifest, ConversationTranscriptAuxManifest,
    ConversationTranscriptPageIndex, RecallIndexAddressKind, TaskLearningByChatIndex,
    TypedRecallIndex,
};

use crate::store_internal::recall_read::{
    RecallImmutableReadContext, RecallReadSetClosureEvidence, RecallReadView,
};

use crate::store_internal::schema::{
    canonical_mor_intent_digest_from_core_digest, is_relationship_source_protected_json_namespace,
    is_subject_soul_protected_json_namespace, relationship_source_revision_key,
    relationship_source_scope_key, subject_soul_generation_tombstone_key,
    subject_soul_relationship_projection_key, subject_soul_revision_material_key,
    subject_soul_scope_key, AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
    SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};

use crate::store_internal::subject_soul::{
    RelationshipSourceStoreMutationOutcome, RelationshipSourceStoreMutationPlan,
    RelationshipSourceVerifiedStoreRead, SubjectSoulStoreFailure, SubjectSoulStoreFailureStage,
    SubjectSoulStoreMutationOutcome, SubjectSoulStoreMutationPlan, SubjectSoulStorePostImage,
    SubjectSoulVerifiedStoreRead,
};

use crate::store_internal::{
    canonical_subject_soul_full_intent_digest, governed_evidence_source_claim_manifest_key,
    materialize_runtime_lifecycle_store_event, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest, GraphRepairAuthority, MemoryStoreEvent,
    MemoryStoreEventKind, RuntimeLifecycleStoreBinding, StoreBackendKind, StoreBlobPrecondition,
    StoreEventScope, StoreGovernedEvidenceExactReadRequest, StoreJsonPrecondition, StoreMutation,
    StoreMutationBatch, StoreMutationBatchReport, StoreMutationBudgetReport,
    StoreMutationOperationOutcome, StoreMutationOperationPlan, StoreMutationOperationPreflight,
    StoreOwnerMutationPlan, StorePlatform, StoreReadReceipt, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};

use bm_core::budget::{RuntimeBudgetAuthority, RuntimeBudgetReport, TranscriptGovernanceBudget};

use bm_core::feature_gate::{profile_capability_catalog, ProfileCapabilityCatalogEntry, ProfileId};

use bm_core::llm::{LlmClient as CoreLlmClient, LlmHttpClient};

#[cfg(test)]
use bm_core::memory::LongTermMemoryProvenance;

use bm_core::memory::{
    allocate_recall_delivery_candidates, build_current_dynamic_state_resolution_report,
    build_deferred_governance_queue_report, build_governed_evidence_document_facet_index_doc,
    build_governed_recall_eligibility_report, build_historical_dynamic_state_resolution_report,
    build_long_term_memory_facet_index_doc, build_memory_graph_persistence_plan,
    build_procedural_memory_delivery_report, build_temporal_memory_graph_from_evidence,
    build_temporal_memory_graph_from_parts, canonical_recall_evidence_group,
    canonical_turn_learning_digest, coalesce_continuity_snapshot_import_plans,
    commit_canonical_turn_delta_with_transcript, compile_inhabited_subject_projection,
    default_agent_subject_id, default_memory_space_id, filter_host_refs_for_transcript_view,
    finalize_procedural_memory_delivery_report, govern_write_candidates,
    governed_evidence_source_ref_from_document, governed_long_term_owner_evidence_bindings,
    governed_memory_recall_candidate_id, inspect_intelligence_replay, inspect_memory_hygiene,
    inspect_working_recall, load_prompt_memory_context, long_term_version_head_key,
    long_term_version_material_key, long_term_version_scope_manifest_key,
    memory_facet_manifest_key, memory_facet_posting_key, memory_graph_backlink_key,
    memory_graph_integrity_incident_token, memory_graph_recall_index_key,
    memory_graph_scope_digest, memory_graph_scope_manifest_key, normalize_private_garden_doc_path,
    plan_continuity_snapshot_import, plan_governed_evidence_document_delete,
    plan_governed_evidence_document_upsert, plan_governed_shared_memory_in_space,
    plan_long_term_memory_control_mutation, plan_long_term_memory_governance_policy_mutation,
    plan_long_term_memory_owner_mutation, plan_long_term_memory_upsert,
    plan_relationship_source_control, plan_self_runtime, plan_subject_soul_autonomous_cycle_v1,
    plan_subject_soul_lifecycle_v1, plan_subject_soul_provision_v1,
    plan_subject_soul_relationship_projection_v1, plan_temporal_memory_graph_write,
    post_turn_governance_transcript_digest, project_current_long_term_recall_lifecycle_facts,
    project_historical_long_term_recall_lifecycle_facts, relationship_scope,
    rerank_recall_with_temporal_graph, rerank_recall_with_temporal_graph_and_facets,
    run_long_term_memory_refresh, run_long_term_memory_refresh_strict,
    run_memory_retention_compaction, run_post_reply_memory_maintenance,
    run_private_garden_governance, run_private_garden_governance_strict,
    scoped_governed_evidence_document_key, scoped_governed_evidence_source_ref_key,
    scoped_long_term_control_storage_key, scoped_long_term_memory_storage_key,
    scoped_memory_facet_owner_storage_key, score_recall_delivery_texts,
    select_long_term_current_recall_query_time, select_long_term_historical_recall_query_time,
    subject_soul_lifecycle_intent_digest_v1, subject_soul_provision_intent_digest_v1,
    transcript_cursor_governance_context_digest, validate_governed_evidence_document,
    validate_governed_evidence_source_ref, validate_memory_facet_manifest,
    validate_memory_facet_posting, validate_memory_facet_read_chain,
    validate_memory_graph_read_chain, validate_memory_graph_revision_doc,
    validate_memory_graph_scope_manifest, AutonomyStrategy, AutonomyStrategyStore,
    CanonicalTurnDelta, CanonicalTurnTranscriptCommitOptions, CompactMemoryGraph,
    ContinuitySnapshotImportContext, ContinuitySnapshotImportPlan, ConversationKey,
    ConversationTranscriptStore, CoreRevisionLedger, CoreRevisionLedgerStore,
    DeferredGovernanceQueueReport, DerivedMemoryPlane, DerivedMemoryRef,
    DroppedProjectionCandidate, DynamicStateResolutionReport, EvidenceBacklink,
    EvidenceDocumentScope, FacetCoverageSelectionReport, FacetRankFusionCandidateReport,
    FacetRankFusionReport, FacetReportAudience, FeltSignificance, FeltSignificanceStore,
    GovernedEvidenceBinding, GovernedEvidenceDocument, GovernedEvidenceDocumentDeletePlan,
    GovernedEvidenceDocumentPlan, GovernedEvidenceSourceRef, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, GovernedProfileBudgetDrop, GovernedRecallAuthorityGates,
    GovernedRecallDisclosure, GovernedRecallEligibility, GovernedRecallEligibilityDecision,
    GovernedRecallEligibilityReason, GovernedRecallEligibilityReport, GovernedRecallTemporalQuery,
    GovernedRequiredPremiseGate, GovernedWriteDecision, GraphFacetPropagationContext,
    GraphRecallCandidateScore, GraphRecallExpansionBudget, GraphRecallRerankReport, IngressKind,
    InhabitedSubjectProjection, InhabitedSubjectProjectionInput, InnerConflict, InnerConflictStore,
    InnerLife, InnerLifeStore, LongTermControlOperation, LongTermMemoryControlAuditEvent,
    LongTermMemoryControlDetailRequest as CoreLongTermMemoryControlDetailRequest,
    LongTermMemoryControlListRequest as CoreLongTermMemoryControlListRequest,
    LongTermMemoryControlMutationRequest as CoreLongTermMemoryControlMutationRequest,
    LongTermMemoryControlReadStore, LongTermMemoryControlWrite, LongTermMemoryDraft,
    LongTermMemoryDraftAdmissionPolicy, LongTermMemoryEntry, LongTermMemoryEntryPlan,
    LongTermMemoryExtractionState, LongTermMemoryHeadManifest, LongTermMemoryKind,
    LongTermMemoryOwnerMutation, LongTermMemoryOwnerWrite, LongTermMemoryQuery,
    LongTermMemoryReadStore, LongTermMemoryRefreshContext, LongTermMemoryRefreshOutcome,
    LongTermMemoryRefreshRequestOutcome, LongTermMemoryRetainedRevisionDigest,
    LongTermMemorySourceScope, LongTermMemoryStore, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionReadProjection, LongTermMemoryVersionScopeManifest, MemoryCandidateTarget,
    MemoryEvidenceAuthority, MemoryFacet, MemoryFacetIndexDoc, MemoryFacetIndexManifest,
    MemoryFacetOwnerVersion, MemoryFacetPostingDoc, MemoryFacetPostingRevision, MemoryFacetStatus,
    MemoryGraphBacklinkMembership, MemoryGraphDependencyRef, MemoryGraphEdge,
    MemoryGraphEdgeMembership, MemoryGraphEvidence, MemoryGraphNode, MemoryGraphNodeKind,
    MemoryGraphNodeMembership, MemoryGraphOwnerBinding, MemoryGraphPersistencePlan,
    MemoryGraphRecallIndexDoc, MemoryGraphRevisionDoc, MemoryGraphScopeManifest,
    MemoryGraphWritePlan, MemoryHygieneContext, MemoryLongTermAffectedFacetDoc,
    MemoryLongTermGovernancePolicy, MemoryLongTermMutation, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryMutationReceipt,
    MemoryPlaneGovernanceReport, MemoryPrivacyClass, MemorySubjectVisibilityDecision,
    MemorySubjectVisibilityPolicy, MemoryTurnDeliveryStatus, MemoryUpdateLineageReport,
    MemoryWriteAuthority, MemoryWriteCandidate, MemoryWriteDomain, MentalPrivacyState,
    MentalPrivacyStore, OuterVoice, OuterVoiceStore, ParsedLongTermMemoryExtraction,
    PostReplyMemoryMaintenanceContext, PostReplyMemoryMaintenanceInput,
    PostTurnGovernanceAttemptAuthorityV3, PostTurnGovernanceBindingSnapshotV1,
    PostTurnGovernanceDecisionSummaryV1, PostTurnGovernanceExecutionBindingV1,
    PostTurnGovernanceIdentityV2, PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2,
    PostTurnGovernancePrivacyAuthorityV1, PostTurnLearningEvidenceV3, PostTurnPrivateGardenReport,
    PostTurnSemanticGovernanceReport, PremiseTypedSource, PrivateDocStore, PrivateDocWorkspace,
    PrivateGardenDoc, PrivateGardenDocRecord, PrivateGardenGovernanceContext,
    PrivateGardenGovernanceInput, PrivateGardenGovernanceManifestEntry,
    PrivateGardenGovernanceOutcome, PrivateGardenStore, ProceduralFeedbackAuthorityV2,
    ProceduralFeedbackIdentityV1, ProceduralFeedbackJobV2, ProceduralMemoryDeliveryReport,
    ProjectionBudgetDecision, ProjectionFaithfulnessCheck, ProjectionPrivacyDecision,
    PromptMemoryContextParams, PromptParticipationPlan, PromptProjectionSource,
    PromptProjectionSurfaceRole, PromptRecallIntent, QueryFacet, QueryFacetInput, QueryFacetParser,
    RecallCandidate, RecallDeliveryCandidate, RecallDeliveryOrderingPolicy, RecallDeliveryText,
    RecallSelectionReport, RedactedTranscriptSlice, RelationshipConstitution,
    RelationshipConstitutionStore, RelationshipPortfolio, RelationshipPortfolioStore,
    RelationshipSourceConstitutionV1, RelationshipSourceControlAuthorityV1,
    RelationshipSourceControlErrorKeyV1, RelationshipSourceControlIntentV1,
    RelationshipSourceControlReportV1, RelationshipSourceExpectedStateV1,
    RelationshipSourceReadRequestV1, RelationshipSourceReadSelectorV1, RelationshipTopology,
    RelationshipTopologyStore, SelfAuthoredCore, SelfAuthoredCoreRefreshPlanV1,
    SelfAuthoredCoreStore, SelfContinuity, SelfContinuityStore, SelfModel, SelfModelStore,
    SelfRuntimeContext, SelfRuntimeInitialPlanningStateV1, SelfRuntimeJobPayload,
    SelfRuntimePlannedEffectV1, SelfRuntimeTrigger, SessionMessage, SessionMessageRecord,
    SessionStore, SessionSummaryStore, SharedFactWriteGovernanceContext, SharedMemoryWriteOutcome,
    SharedMemoryWriteReason, SharedMemoryWriteSource, SubjectKind, SubjectLifecycleState,
    SubjectProjectionBoundaryProtocolReport, SubjectProjectionMountReport, SubjectProjectionReport,
    SubjectProjectionWorkIntegrityReport, SubjectRegistry, SubjectRelationshipGraph,
    SubjectRelationshipKind, SubjectScopedRuntime, SubjectSoulAutonomousCycleIntentV1,
    SubjectSoulAutonomousCyclePlanV1, SubjectSoulAutonomousRevisionDeltaV1,
    SubjectSoulExpectedStateV1, SubjectSoulGenerationLayerKindV1,
    SubjectSoulGenerationLayerMutationV1, SubjectSoulGenerationTombstoneV1,
    SubjectSoulLifecycleActionV1, SubjectSoulLifecycleAuthorityV1, SubjectSoulLifecycleErrorKey,
    SubjectSoulLifecycleMutationRequestV1, SubjectSoulLifecycleStateV1,
    SubjectSoulManifestAddressV1, SubjectSoulMutationOutcomeV1, SubjectSoulMutationReportV1,
    SubjectSoulOperatorSafeExportV1, SubjectSoulOwnedDocumentV1, SubjectSoulOwnerV1,
    SubjectSoulProvisionIntentV1, SubjectSoulProvisionPlanV1, SubjectSoulReadOutcomeV1,
    SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    SubjectSoulRelationshipProjectionPlanV1, SubjectSoulRelationshipRuntimeInputV1,
    SubjectSoulRelationshipRuntimeReadStore, SubjectSoulRevisionAddressBindingsV1,
    SubjectSoulSelfAuthoredPostImageAddressesV1, SubjectSoulSelfAuthoredRevisionBasisV1,
    SubjectSoulVerifiedSnapshotV1, TemperamentContinuity, TemperamentContinuityStore,
    TemporalMemoryGraphBuildReport, TemporalMemoryGraphGateReport, TranscriptAttrEnvelope,
    TranscriptAttrWriteRejection, TranscriptAttrWriteReport, TranscriptConversationAlias,
    TranscriptCursorDisclosurePolicyV1, TranscriptCursorOperationKind, TranscriptEvidenceRef,
    TranscriptInputMessage, TranscriptLifecycleReport as CoreTranscriptLifecycleReport,
    TranscriptLifecycleRequest as CoreTranscriptLifecycleRequest, TranscriptLifecycleState,
    TranscriptRedactionReason, TranscriptRedactionReportItem, TranscriptRedactionState,
    TranscriptRepairReport as CoreTranscriptRepairReport, TranscriptReplayView,
    TranscriptSearchNormalizerV1, TranscriptSearchQuery, TranscriptSearchScope,
    TranscriptTimelineAnchor, TranscriptTurnCursor, TranscriptTurnRecord,
    WorkingRecallInspectionInput, LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE, MAX_LONG_TERM_MEMORY_ITEMS,
    MEMORY_FACET_INDEX_NAMESPACE, MEMORY_FACET_POSTING_NAMESPACE,
    POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION, PRIVATE_GARDEN_MAX_DOC_BYTES,
    TRANSCRIPT_CURSOR_DISCLOSURE_POLICY_SCHEMA_V1,
};

use bm_core::metrics::{
    OperatorReadinessReport, RuntimeMetricEvent, RuntimeMetricEventKind, RuntimeMetricsQuery,
    RuntimeMetricsReport,
};

use bm_core::platform::{Platform, SkillStorage};

use bm_core::resource::RuntimeResourceSnapshot;

use bm_core::runtime::soul_kernel::{
    inspect_soul_kernel, plan_soul_kernel_recovery, SoulKernelInspectContext,
    SoulKernelRecoveryAction,
};

use bm_core::runtime::{
    build_runtime_lifecycle_diagnosis, RuntimeLifecycleDisposition, RuntimeLifecycleEffect,
    RuntimeLifecycleEngine, RuntimeLifecycleEvent, RuntimeLifecycleEventKind,
    RuntimeLifecycleModeInput, RuntimeLifecycleOperation, RuntimeLifecycleReport,
    RuntimeLifecycleTrigger,
};

use bm_core::skills::{
    agent_tool_experience_head_key, agent_tool_experience_scope_manifest_key,
    build_agent_skill_registry_snapshot, build_agent_tool_registry_report,
    build_projected_agent_skill_hints, build_runtime_skill_projection_material,
    build_runtime_skill_recall_plan, canonical_agent_tool_experience_owner_id,
    retrieve_agent_skill_hits, runtime_skill_projection_candidate_ref,
    runtime_skill_scope_manifest_key, select_subject_agent_tool_hints,
    validate_agent_tool_registry_snapshot, AgentSkillDirConfig, AgentSkillProjectionAudit,
    AgentSkillRegistrySnapshot, AgentToolExperienceHeadBindingV1, AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceRetainedRevisionDigestV3,
    AgentToolExperienceRevisionMaterialV4, AgentToolExperienceScopeManifestV1,
    AgentToolExperienceSelectionInput, AgentToolProjectionAudit, AgentToolRegistryReport,
    AgentToolRegistrySnapshot, AgentToolSelectionReport, RuntimeSkillApplicabilityContext,
    RuntimeSkillAvailability, RuntimeSkillCreationRef, RuntimeSkillDeliveryDropReason,
    RuntimeSkillLifecycleState, RuntimeSkillOperationAuthorityRef, RuntimeSkillOwnerBinding,
    RuntimeSkillOwnerLocator, RuntimeSkillOwnerRecord, RuntimeSkillOwningScope,
    RuntimeSkillPremise, RuntimeSkillPremiseObservation, RuntimeSkillProceduralContent,
    RuntimeSkillProjectionMaterial, RuntimeSkillProjectionRenderReceipt,
    RuntimeSkillRecallAuthority, RuntimeSkillRecallBudgetAuthority, RuntimeSkillRecallPlan,
    RuntimeSkillRecallQuery, RuntimeSkillScopeManifest,
};

#[cfg(feature = "nonproduction-replay-harness")]
use bm_core::skills::{
    govern_runtime_skill_write_shapes, RuntimeSkillEvidenceBinding, RuntimeSkillEvidenceKind,
    RuntimeSkillFailureMode, RuntimeSkillIntrinsicContract, RuntimeSkillLifecycle,
    RuntimeSkillProjectionPolicy, RuntimeSkillTrigger, RuntimeSkillTriggerKind,
    RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
};

use serde::de::DeserializeOwned;

use serde::Serialize;

use sha2::{Digest, Sha256};

use crate::ops::{
    LLMRuntimeProjectionEnvelope, MemoryProjectionDeliveryDigestContentEntry,
    MemoryProjectionDeliveryDigestEntry, MemoryProjectionDeliveryDigestManifest,
    MemoryProjectionProceduralDigestContentEntry, MemoryProjectionProceduralDigestReceipt,
    MemoryProjectionSurfaceSet, RelationshipSourceReadReportV1, RelationshipSourceSdkError,
    RelationshipSourceSdkOperation, RelationshipSourceSdkResult, RuntimeProjectionSourceBlock,
    SoulGovernanceSdkErrorDisposition, SubjectSoulGovernedDisclosureDispositionV1,
    SubjectSoulGovernedDisclosureReportV1, SubjectSoulGovernedDisclosureRequestV1,
    SubjectSoulSdkError, SubjectSoulSdkOperation, SubjectSoulSdkResult,
};

use crate::store_internal::post_turn_governance::{
    block_claimed_governance_job, block_governance_job, cancel_governance_job,
    claim_governance_job, complete_governance_job_with_memory_plan,
    complete_governance_job_with_subject_soul_plan, dead_letter_governance_job,
    ensure_binding_snapshot, governance_completion_transaction_id,
    governance_recovery_operation_was_committed, read_binding_snapshot,
    read_job as read_governance_job, read_scope_index as read_governance_scope_index,
    reconcile_governance_intents, renew_governance_job_lease, resume_governance_job,
    resume_governance_job_for_credential, resume_governance_job_for_provider_permission,
    retry_governance_job, GovernanceIntentEnsureOutcome,
};

#[allow(unused_imports)]
use crate::store_internal::procedural_feedback::{
    claim_procedural_feedback_job, discover_procedural_feedback_jobs,
    ensure_post_turn_learning_intents as ensure_durable_post_turn_learning_intents,
    read_scope_index as read_procedural_feedback_scope_index,
    reconcile_procedural_feedback_intents, retry_procedural_feedback_job,
    terminate_procedural_feedback_job, ProceduralIntentEnsureOutcome,
};

use crate::{
    Error, LlmClient, MemoryArchiveScope, MemoryCapabilityCatalog, MemoryCapabilityPolicy,
    MemoryCloseReport, MemoryCloseRequest, MemoryConsolidationReport, MemoryConsolidationState,
    MemoryConversationListReport, MemoryConversationListRequest, MemoryEvalEvidenceApplicability,
    MemoryEvalQuestionEvaluation, MemoryEvalRecallAtK, MemoryEvalRecallBenchmarkContext,
    MemoryEvalRecallCandidate, MemoryEvalRecallCandidateRenderLoss,
    MemoryEvalRecallCandidateSelectionLoss, MemoryEvalRecallEvidenceGroupCoverage,
    MemoryEvalRecallEvidenceRefIndexEntry, MemoryEvalRecallFacetStageDiagnostics,
    MemoryEvalRecallGoldRank, MemoryEvalRecallGraphDistanceToGold, MemoryEvalRecallLossEntry,
    MemoryEvalRecallLossLedger, MemoryEvalRecallMetrics, MemoryEvalRecallPrivacyReport,
    MemoryEvalRecallReport, MemoryEvalRecallRequest, MemoryEvalRecallStageCandidateMatch,
    MemoryEvalRecallStageDiagnostics, MemoryEvalRecallStageEvidenceRefs,
    MemoryEvidenceDocumentMutation, MemoryEvidenceDocumentReadReport,
    MemoryEvidenceDocumentReadRequest, MemoryEvidenceDocumentView,
    MemoryEvidenceDocumentWriteSummary, MemoryEvidenceRefView, MemoryEvidenceRefVisibility,
    MemoryFacetRecallIndexReport, MemoryGovernanceActiveJobsReport,
    MemoryGovernanceActiveJobsRequest, MemoryGovernanceAttemptAuthorityReport,
    MemoryGovernanceAttemptAuthorityRequest, MemoryGovernanceBlockKind,
    MemoryGovernanceClaimedJobBlockReport, MemoryGovernanceClaimedJobBlockRequest,
    MemoryGovernanceJobBlockReport, MemoryGovernanceJobBlockRequest,
    MemoryGovernanceJobClaimReport, MemoryGovernanceJobClaimRequest, MemoryGovernanceJobFailReport,
    MemoryGovernanceJobFailRequest, MemoryGovernanceJobRenewReport,
    MemoryGovernanceJobRenewRequest, MemoryGovernanceJobResumeReport,
    MemoryGovernanceJobResumeRequest, MemoryGovernanceJobRetryReport,
    MemoryGovernanceJobRetryRequest, MemoryGovernanceJobRunReport, MemoryGovernanceJobRunRequest,
    MemoryGovernanceJobStatusReport, MemoryGovernanceJobStatusRequest,
    MemoryGovernancePolicyMutationReport, MemoryGovernanceReconcileReport,
    MemoryGovernanceReconcileRequest, MemoryGraphIntegrityMaintenanceReport,
    MemoryGraphIntegrityMaintenanceRequest, MemoryGraphRecallIndexReport, MemoryInspectionReport,
    MemoryInspectionRequest, MemoryLongTermDetailReport, MemoryLongTermDetailRequest,
    MemoryLongTermListReport, MemoryLongTermListRequest, MemoryLongTermMutationReport,
    MemoryLongTermMutationRequest, MemoryLongTermPolicyRequest, MemoryMaintenanceReport,
    MemoryMaintenanceRequest, MemoryMutationExecution, MemoryOperationVisibility,
    MemoryPrivacyPolicy, MemoryProceduralLearningIntentReport, MemoryProfile,
    MemoryProjectionAuditReport, MemoryProjectionGatewayAuditView, MemoryProjectionOutput,
    MemoryProjectionPrivateGateAudit, MemoryProjectionReport, MemoryProjectionRequest,
    MemoryProjectionSafeAuditReport, MemoryProjectionSectionAudit, MemoryProjectionSourceAudit,
    MemoryRecallDeliveryReport, MemoryRecallDeliverySafeView, MemoryRecallRenderDecision,
    MemoryRecallRenderDropReason, MemoryRecallReport, MemoryRecallRequest,
    MemoryRecallSelectionDecision, MemoryRecallSelectionDropReason, MemoryRecoverReport,
    MemoryRecoverRequest, MemoryRenderedEvidenceCapsule, MemoryReplayReport, MemoryReplayRequest,
    MemoryRetentionCompactionReport, MemoryRetentionCompactionRequest, MemoryRuntimeSystemKind,
    MemorySpaceExportReport, MemorySpaceExportRequest, MemorySpaceImportReport,
    MemorySpaceImportRequest, MemoryStoreHandle, MemoryTranscriptActivityReport,
    MemoryTranscriptActivityRequest, MemoryTranscriptAttrWriteReport,
    MemoryTranscriptAttrWriteRequest, MemoryTranscriptCommitReport, MemoryTranscriptCommitRequest,
    MemoryTranscriptExportReport, MemoryTranscriptExportRequest, MemoryTranscriptLifecycleReport,
    MemoryTranscriptLifecycleRequest, MemoryTranscriptRepairReport, MemoryTranscriptRepairRequest,
    MemoryTranscriptReplayReport, MemoryTranscriptReplayRequest, MemoryTranscriptSearchReport,
    MemoryTranscriptSearchRequest, MemoryTranscriptSearchScope, MemoryTranscriptTimelineReport,
    MemoryTranscriptTimelineRequest, MemoryTurnFinalizeReport, MemoryTurnFinalizeRequest,
    MemoryWriteReport, MemoryWriteRequest, MemoryWriteTransactionReport, PressureLevel,
    PrivateDisclosureIntegrityReport, PrivateDisclosureSurfaceReport, ProceduralMemoryDeliveryView,
    ProviderProjectionPayload, Result, RuntimeDisclosureProtocolReport, RuntimeOperatorAction,
    RuntimeOperatorActionReport, RuntimeSkillDetailReport, RuntimeSkillDetailRequest,
    RuntimeSkillEditRequest, RuntimeSkillListReport, RuntimeSkillListRequest,
    RuntimeSkillMutationReport, RuntimeSkillRetireRequest, RuntimeSkillSetEnabledRequest,
    RuntimeSkillSummary, SoulLifeProjectionReport, TemporalMemoryGraphMutationReport,
    TemporalMemoryGraphNodeOwnerRef, TemporalMemoryGraphWriteRequest, WorkIntegrityReport,
    MEMORY_PROJECTION_DELIVERY_DIGEST_SCHEMA_VERSION,
};

#[cfg(feature = "nonproduction-replay-harness")]
use crate::{
    GovernedRuntimeSkillWriteInput, RuntimeSkillApplicability, RuntimeSkillWrite,
    RuntimeSkillWriteSource,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryIdentity {
    pub agent_id: String,
    pub owner_id: String,
}

thread_local! {
    static ACTIVE_RUNTIME_BUDGET_LEASES: RefCell<Vec<ActiveRuntimeBudgetLease>> = const {
        RefCell::new(Vec::new())
    };
}

/// A request-scoped runtime budget admission issued by one runtime authority.
///
/// Its fields are private so request owners may carry it, but cannot forge or rewrite it.
pub struct RuntimeBudgetLease {
    inner: Arc<RuntimeBudgetLeaseInner>,
}

struct RuntimeBudgetLeaseInner {
    authority: Arc<RuntimeBudgetAuthority>,
    report: RuntimeBudgetReport,
    state: AtomicU8,
}

const RUNTIME_BUDGET_LEASE_ISSUED: u8 = 0;

const RUNTIME_BUDGET_LEASE_ACTIVE: u8 = 1;

const RUNTIME_BUDGET_LEASE_CONSUMED: u8 = 2;

struct ActiveRuntimeBudgetLease {
    inner: Arc<RuntimeBudgetLeaseInner>,
}

impl RuntimeBudgetLease {
    pub fn report(&self) -> &RuntimeBudgetReport {
        &self.inner.report
    }

    pub fn report_id(&self) -> &str {
        &self.inner.report.report_id
    }

    pub(crate) fn issue(authority: Arc<RuntimeBudgetAuthority>) -> Result<Self> {
        if let Some(inner) = ACTIVE_RUNTIME_BUDGET_LEASES.with(|leases| {
            leases
                .borrow()
                .iter()
                .rev()
                .find(|frame| Arc::ptr_eq(&frame.inner.authority, &authority))
                .map(|frame| Arc::clone(&frame.inner))
        }) {
            return Ok(Self { inner });
        }
        let now_secs = current_resource_unix_secs();
        let report = authority.current_report(now_secs);
        if report.resource_snapshot.stale || report.resource_snapshot.is_expired(now_secs) {
            return Err(Error::config(
                "runtime_budget_lease",
                "runtime_budget_authority_returned_non_fresh_report",
            ));
        }
        Ok(Self {
            inner: Arc::new(RuntimeBudgetLeaseInner {
                authority,
                report,
                state: AtomicU8::new(RUNTIME_BUDGET_LEASE_ISSUED),
            }),
        })
    }

    pub(crate) fn active_report(
        authority: &Arc<RuntimeBudgetAuthority>,
    ) -> Option<RuntimeBudgetReport> {
        ACTIVE_RUNTIME_BUDGET_LEASES.with(|active| {
            active
                .borrow()
                .iter()
                .rev()
                .find(|frame| Arc::ptr_eq(&frame.inner.authority, authority))
                .map(|frame| frame.inner.report.clone())
        })
    }

    pub(crate) fn enter_scope(
        &self,
        authority: &Arc<RuntimeBudgetAuthority>,
    ) -> Result<Option<RuntimeBudgetLeaseScope>> {
        if !Arc::ptr_eq(&self.inner.authority, authority) {
            return Err(Error::config(
                "runtime_budget_lease",
                "runtime_budget_lease_authority_mismatch",
            ));
        }
        let now_secs = current_resource_unix_secs();
        self.inner.report.validate_for_admission(now_secs)?;
        let active_identity = ACTIVE_RUNTIME_BUDGET_LEASES.with(|active| {
            active
                .borrow()
                .iter()
                .rev()
                .find(|frame| Arc::ptr_eq(&frame.inner.authority, &self.inner.authority))
                .map(|frame| Arc::ptr_eq(&frame.inner, &self.inner))
        });
        match active_identity {
            Some(true) => return Ok(None),
            Some(false) => {
                return Err(Error::config(
                    "runtime_budget_lease",
                    "nested_runtime_budget_lease_identity_conflict",
                ));
            }
            None => {}
        }
        self.inner
            .state
            .compare_exchange(
                RUNTIME_BUDGET_LEASE_ISSUED,
                RUNTIME_BUDGET_LEASE_ACTIVE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|state| {
                let reason = if state == RUNTIME_BUDGET_LEASE_CONSUMED {
                    "runtime_budget_lease_already_consumed"
                } else {
                    "runtime_budget_lease_already_active"
                };
                Error::config("runtime_budget_lease", reason)
            })?;
        ACTIVE_RUNTIME_BUDGET_LEASES.with(|active| {
            active.borrow_mut().push(ActiveRuntimeBudgetLease {
                inner: Arc::clone(&self.inner),
            })
        });
        Ok(Some(RuntimeBudgetLeaseScope {
            inner: Arc::clone(&self.inner),
        }))
    }

    pub(crate) fn execute<T>(
        &self,
        authority: &Arc<RuntimeBudgetAuthority>,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let _scope = self.enter_scope(authority)?;
        operation()
    }
}

impl std::fmt::Debug for RuntimeBudgetLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeBudgetLease")
            .field("report_id", &self.inner.report.report_id)
            .field("profile", &self.inner.report.profile)
            .finish_non_exhaustive()
    }
}

pub(crate) struct RuntimeBudgetLeaseScope {
    inner: Arc<RuntimeBudgetLeaseInner>,
}

impl Drop for RuntimeBudgetLeaseScope {
    fn drop(&mut self) {
        ACTIVE_RUNTIME_BUDGET_LEASES.with(|active| {
            let popped = active.borrow_mut().pop();
            debug_assert!(popped
                .as_ref()
                .is_some_and(|frame| Arc::ptr_eq(&frame.inner, &self.inner)));
        });
        self.inner
            .state
            .store(RUNTIME_BUDGET_LEASE_CONSUMED, Ordering::Release);
    }
}

#[cfg(test)]
fn open_test_store_platform(
    config: crate::store_internal::StoreBackendConfig,
) -> Result<StorePlatform> {
    StorePlatform::open(config)
}

#[cfg(test)]
fn open_test_memory_store(
    config: crate::store_internal::StoreBackendConfig,
) -> Result<MemoryStoreHandle> {
    open_test_store_platform(config).map(MemoryStoreHandle::from_platform)
}

#[cfg(test)]
fn test_host_profile() -> ProfileId {
    #[cfg(feature = "nonproduction-replay-harness")]
    {
        ProfileId::native_dev_full().expect("native dev-full profile")
    }
    #[cfg(all(not(feature = "nonproduction-replay-harness"), target_os = "macos"))]
    {
        ProfileId::DesktopMacosEmbeddedSdk
    }
    #[cfg(all(not(feature = "nonproduction-replay-harness"), target_os = "windows"))]
    {
        ProfileId::DesktopWindowsEmbeddedSdk
    }
    #[cfg(all(not(feature = "nonproduction-replay-harness"), target_os = "linux"))]
    {
        ProfileId::DesktopLinuxEmbeddedSdk
    }
}

#[cfg(test)]
mod historical_as_of_profile_admission_tests {
    use super::*;

    fn obsolete_decision(owner_id: &str) -> GovernedRecallEligibilityDecision {
        GovernedRecallEligibilityDecision {
            eligibility: GovernedRecallEligibility::Excluded,
            primary_reason: Some(GovernedRecallEligibilityReason::Obsolete),
            reasons: vec![GovernedRecallEligibilityReason::Obsolete],
            owner_revision_ref: bm_core::memory::GovernedOwnerRevisionRef::try_new(
                GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner_id),
                1,
            )
            .expect("owner revision"),
            query_time: 2,
            effective_time: 2,
            premise_decision_ref: None,
            profile_budget_drop: GovernedProfileBudgetDrop::None,
        }
    }

    #[test]
    fn all_four_nonparticipating_profiles_fail_the_runtime_gate() {
        for profile in [
            ProfileId::EspStandaloneMemory,
            ProfileId::EspEmbeddedSdk,
            ProfileId::LinuxDeviceStandaloneMemory,
            ProfileId::LinuxDeviceEmbeddedSdk,
        ] {
            let error = ensure_historical_as_of_profile_participation(profile)
                .expect_err("nonparticipating historical profile must fail closed");
            assert_eq!(error.stage(), "governed_historical_recall");
        }
    }

    #[test]
    fn all_seven_participating_profiles_pass_the_runtime_gate() {
        for profile in [
            ProfileId::DesktopMacosStandaloneMemory,
            ProfileId::DesktopMacosEmbeddedSdk,
            ProfileId::DesktopMacosDevFull,
            ProfileId::DesktopLinuxEmbeddedSdk,
            ProfileId::DesktopWindowsEmbeddedSdk,
            ProfileId::DesktopWindowsDevFull,
            ProfileId::ServerLinuxMemoryGateway,
            ProfileId::ServerLinuxDevFull,
        ] {
            ensure_historical_as_of_profile_participation(profile)
                .expect("participating historical profile");
        }
    }

    #[test]
    fn obsolete_decision_budget_accepts_exact_ceiling_and_rejects_n_plus_one() {
        let decisions = [obsolete_decision("owner-a"), obsolete_decision("owner-b")];
        enforce_historical_obsolete_decision_budget(decisions.iter().take(1), 1)
            .expect("exact obsolete ceiling");
        let error = enforce_historical_obsolete_decision_budget(decisions.iter(), 1)
            .expect_err("obsolete N+1 must fail closed");
        assert_eq!(error.stage(), "governed_historical_recall");
    }
}

#[derive(Clone)]
pub struct MemoryRuntimeConfig {
    pub identity: MemoryIdentity,
    pub memory_space_id: String,
    pub subject_id: String,
    pub scoped_runtime: SubjectScopedRuntime,
    pub subject_registry: SubjectRegistry,
    pub subject_relationship_graph: SubjectRelationshipGraph,
    pub scope: MemoryScope,
    pub profile: ProfileId,
    pub(crate) platform: Arc<dyn Platform>,
    long_term_memory_read_store: Arc<dyn LongTermMemoryReadStore>,
    long_term_memory_control_store: Arc<dyn LongTermMemoryControlReadStore>,
    pub(crate) store_platform: Option<StorePlatform>,
    procedural_selection_signer: Arc<
        std::sync::OnceLock<crate::store_internal::procedural_selection::ProceduralSelectionSigner>,
    >,
    pub llm: Option<Arc<dyn LlmClient>>,
    pub clock: Arc<dyn MemoryClock>,
    pub user_local_time_provider: Arc<dyn crate::UserLocalTimeProvider>,
    pub host_environment_provider: Arc<dyn crate::HostEnvironmentProvider>,
    pub capability_policy: MemoryCapabilityPolicy,
    pub privacy_policy: MemoryPrivacyPolicy,
    pub space_knowledge_write_allowed: bool,
    pub audit_sink: Arc<dyn MemoryAuditSink>,
    runtime_budget_authority: Arc<RuntimeBudgetAuthority>,
    pub agent_skill_registry: AgentSkillRegistrySnapshot,
    procedural_applicability_context: bm_core::memory::ProceduralApplicabilityContextV1,
    runtime_skill_applicability_context: RuntimeSkillApplicabilityContext,
    runtime_skill_premise_observations: Vec<RuntimeSkillPremiseObservation>,
}

pub struct MemoryRuntime {
    pub(crate) config: MemoryRuntimeConfig,
    pub(crate) capabilities: MemoryCapabilityCatalog,
    runtime_skill_materializer_resolver: RuntimeSkillRecallMaterializerResolver,
    lifecycle: RuntimeLifecycleEngine,
    agent_tool_registries: Mutex<Vec<AgentToolRegistrySnapshot>>,
    last_conversation_id: Mutex<Option<String>>,
    governance_current_binding: Mutex<Option<PostTurnGovernanceExecutionBindingV1>>,
    learning_wake_sinks: Mutex<Vec<Weak<dyn crate::MemoryLearningWakeSink>>>,
    pub(crate) last_idle_cycle_disposition: AtomicU8,
    pub(crate) perception: Arc<Mutex<crate::perception::RuntimePerceptionState>>,
}

impl MemoryRuntime {
    fn plan_long_term_control_mutation(
        &self,
        request: CoreLongTermMemoryControlMutationRequest,
    ) -> Result<(
        bm_core::memory::MemoryLongTermMutationReport,
        MemoryStoreMutationPlan,
    )> {
        let human_confirmation_authority =
            self.human_confirmation_actor_for_long_term_operation(&request.operation)?;
        match &request.operation {
            MemoryLongTermMutation::ChangeScope {
                subject_visibility, ..
            } => self.validate_subject_visibility_policy_against_registry(subject_visibility)?,
            MemoryLongTermMutation::Correct { replacement, .. }
            | MemoryLongTermMutation::Supersede { replacement, .. } => {
                self.validate_subject_visibility_policy_against_registry(
                    &replacement.subject_visibility,
                )?;
                if !replacement.governed_evidence_refs.is_empty() {
                    let sources = LongTermSourceContext {
                        platform: self.config.store_platform.as_ref(),
                        memory_space_id: &self.config.memory_space_id,
                        mounted_subject_id: &self.config.scoped_runtime.mounted_subject_id,
                        mounted_relationship_id: self
                            .config
                            .scoped_runtime
                            .relationship_scope
                            .as_ref()
                            .map(|scope| scope.relationship_id.as_str()),
                        admitted_turn: None,
                    };
                    let mut dry_run_preconditions = Vec::new();
                    let _ = sources.admit_governed_evidence_refs(
                        &replacement.governed_evidence_refs,
                        &replacement.subject_visibility,
                        &mut dry_run_preconditions,
                    )?;
                }
            }
            MemoryLongTermMutation::Invalidate { .. }
            | MemoryLongTermMutation::Delete { .. }
            | MemoryLongTermMutation::ForgetByQuery { .. }
            | MemoryLongTermMutation::MarkStale { .. }
            | MemoryLongTermMutation::ChangePrivacy { .. } => {}
        }
        let store = self.config.long_term_memory_read_store.clone();
        let governed_store = GovernedLongTermMemoryReadView {
            runtime: self,
            inner: store.as_ref(),
            facet_store: self.config.store_platform.as_ref(),
        };
        let control_store = self.config.long_term_memory_control_store.clone();
        let core_plan = plan_long_term_memory_control_mutation(
            &governed_store,
            control_store.as_ref(),
            request,
        )?;
        let mut report = core_plan.report;
        let mut mutation_plan = MemoryStoreMutationPlan::default();
        if report.accepted && !report.dry_run {
            let long_term_plan = plan_owner_writes(
                LongTermOwnerPlanningContext {
                    base: &governed_store,
                    control_base: control_store.as_ref(),
                    memory_space_id: &self.config.memory_space_id,
                    factual_owner_id: &self.config.memory_space_id,
                    expected_actor_subject_id: &self.config.scoped_runtime.actor_subject_id,
                    mounted_subject_id: &self.config.scoped_runtime.mounted_subject_id,
                    mounted_relationship_id: self
                        .config
                        .scoped_runtime
                        .relationship_scope
                        .as_ref()
                        .map(|scope| scope.relationship_id.as_str()),
                    human_confirmation_authority: human_confirmation_authority.as_ref(),
                    store_platform: self.config.store_platform.as_ref().ok_or_else(|| {
                        Error::config("long_term_version_plan", "store platform is required")
                    })?,
                    max_retained_revisions_per_owner: self
                        .runtime_budget()
                        .governed_state_budget
                        .max_retained_long_term_revisions_per_owner,
                },
                core_plan.owner_writes,
                core_plan.control_writes,
            )?;
            reconcile_bound_long_term_control_report(&mut report, &long_term_plan.mutations)?;
            let facet_index_mutations = self
                .plan_long_term_facet_index_mutations_for_store_mutations(
                    &long_term_plan.mutations,
                )?;
            report.affected_facet_docs =
                self.long_term_control_affected_facet_docs(&facet_index_mutations.mutations)?;
            mutation_plan.merge(long_term_plan)?;
            mutation_plan.merge(facet_index_mutations)?;
        }
        Ok((report, mutation_plan))
    }

    fn human_confirmation_actor_for_long_term_operation(
        &self,
        operation: &MemoryLongTermMutation,
    ) -> Result<Option<bm_core::memory::LongTermMemoryHumanConfirmationAuthority>> {
        if !matches!(operation, MemoryLongTermMutation::Correct { .. }) {
            return Ok(None);
        }
        let actor_subject_id = &self.config.scoped_runtime.actor_subject_id;
        let Some(actor) = self.config.subject_registry.subject(actor_subject_id) else {
            return Err(Error::config(
                "long_term_human_confirmation_authority",
                "scoped actor is absent from the exact SubjectRegistry",
            ));
        };
        if actor.kind != bm_core::memory::SubjectKind::HumanUser
            || actor.lifecycle_state != bm_core::memory::SubjectLifecycleState::Active
        {
            return Ok(None);
        }
        bm_core::memory::LongTermMemoryHumanConfirmationAuthority::try_from_registry(
            &self.config.subject_registry,
            actor_subject_id,
        )
        .map(Some)
    }

    fn validate_subject_visibility_policy_against_registry(
        &self,
        policy: &MemorySubjectVisibilityPolicy,
    ) -> Result<()> {
        self.validate_subject_visibility_policy_registry_membership(policy)
    }

    fn validate_long_term_draft_subject_visibility_registry_membership(
        &self,
        drafts: &[LongTermMemoryDraft],
    ) -> Result<()> {
        for draft in drafts {
            self.validate_subject_visibility_policy_registry_membership(&draft.subject_visibility)?;
        }
        Ok(())
    }

    fn validate_long_term_entry_subject_visibility_registry_membership(
        &self,
        entries: &[LongTermMemoryEntry],
    ) -> Result<()> {
        for entry in entries {
            self.validate_subject_visibility_policy_registry_membership(&entry.subject_visibility)?;
        }
        Ok(())
    }

    fn reject_reported_subject_visibility_transition(
        &self,
        outcome: &SharedMemoryWriteOutcome,
    ) -> Result<()> {
        if outcome.reports.iter().any(|report| {
            report.reason == SharedMemoryWriteReason::SubjectVisibilityTransitionRequiresControl
        }) {
            return Err(Error::config(
                "long_term_entry_plan",
                "draft rejected: SubjectVisibilityTransitionRequiresControl",
            ));
        }
        Ok(())
    }

    fn validate_subject_visibility_policy_registry_membership(
        &self,
        policy: &MemorySubjectVisibilityPolicy,
    ) -> Result<()> {
        policy.validate_canonical()?;
        let subject_ids = match policy {
            MemorySubjectVisibilityPolicy::AllSubjects => return Ok(()),
            MemorySubjectVisibilityPolicy::OnlySubjects(subject_ids)
            | MemorySubjectVisibilityPolicy::HiddenFromSubjects(subject_ids) => subject_ids,
        };
        if subject_ids
            .iter()
            .any(|subject_id| self.config.subject_registry.subject(subject_id).is_none())
        {
            return Err(Error::config(
                "long_term_subject_visibility",
                "subject visibility policy references a subject absent from SubjectRegistry",
            ));
        }
        Ok(())
    }

    fn subject_visibility_decision_for_subject(
        &self,
        policy: &MemorySubjectVisibilityPolicy,
        mounted_subject_id: &str,
    ) -> Result<MemorySubjectVisibilityDecision> {
        self.validate_subject_visibility_policy_registry_membership(policy)?;
        if self
            .config
            .subject_registry
            .subject(mounted_subject_id)
            .is_none()
        {
            return Err(Error::config(
                "long_term_subject_visibility",
                "mounted subject is absent from SubjectRegistry",
            ));
        }
        policy.decision_for_subject(mounted_subject_id)
    }

    fn long_term_control_affected_facet_docs(
        &self,
        facet_index_mutations: &[StoreMutation],
    ) -> Result<Vec<MemoryLongTermAffectedFacetDoc>> {
        let mut affected = Vec::new();
        let mut delete_keys = Vec::new();
        for mutation in facet_index_mutations {
            match mutation {
                StoreMutation::PutJson {
                    namespace, value, ..
                } if namespace == MEMORY_FACET_INDEX_NAMESPACE => {
                    let doc = serde_json::from_value::<MemoryFacetIndexDoc>(value.clone())
                        .map_err(|error| {
                            Error::config("memory_facet_index_control_report", error.to_string())
                        })?;
                    affected.push(memory_long_term_affected_facet_doc("upsert", &doc));
                }
                StoreMutation::DeleteJson { namespace, key, .. }
                    if namespace == MEMORY_FACET_INDEX_NAMESPACE =>
                {
                    delete_keys.push(key.clone());
                }
                _ => {}
            }
        }

        if delete_keys.is_empty() {
            return Ok(affected);
        }
        let Some(store_platform) = self.config.store_platform.as_ref() else {
            return Ok(affected);
        };
        let docs = store_platform
            .read_json_docs_by_keys(MEMORY_FACET_INDEX_NAMESPACE, &delete_keys)
            .map_err(|error| {
                Error::config("memory_facet_index_control_report", error.to_string())
            })?;
        for doc in docs {
            let facet_doc =
                serde_json::from_value::<MemoryFacetIndexDoc>(doc.value).map_err(|error| {
                    Error::config("memory_facet_index_control_report", error.to_string())
                })?;
            affected.push(memory_long_term_affected_facet_doc("delete", &facet_doc));
        }
        Ok(affected)
    }

    fn plan_memory_governance_policy_mutation(
        &self,
        operation: bm_core::memory::MemoryGovernancePolicyMutation,
        identity: &MemoryMutationOperationIdentity,
        reason: String,
        dry_run: bool,
        now_secs: u64,
    ) -> Result<(
        bm_core::memory::MemoryGovernancePolicyMutationReport,
        MemoryStoreMutationPlan,
    )> {
        let control_store = self.config.long_term_memory_control_store.clone();
        let core_plan = plan_long_term_memory_governance_policy_mutation(
            control_store.as_ref(),
            operation,
            identity,
            reason,
            dry_run,
            now_secs,
        )?;
        let report = core_plan.report;
        let plan = if report.accepted && !report.dry_run {
            plan_control_writes(
                control_store.as_ref(),
                &self.config.memory_space_id,
                core_plan.control_writes,
            )?
        } else {
            MemoryStoreMutationPlan::default()
        };
        Ok((report, plan))
    }

    fn read_runtime_skill_locator_snapshot(
        &self,
        locator: &RuntimeSkillOwnerLocator,
        stage: &'static str,
    ) -> Result<RuntimeSkillScopeSnapshot> {
        if !locator.validate_for(&self.config.memory_space_id) {
            return Err(Error::invalid_input(
                stage,
                "runtime skill owner locator is invalid",
            ));
        }
        self.runtime_skill_transaction_scope(locator.owning_scope())?;
        read_runtime_skill_scope_snapshot(
            self.config
                .store_platform
                .as_ref()
                .ok_or_else(|| Error::config(stage, "store platform is required"))?,
            &self.config.memory_space_id,
            locator.owning_scope(),
            self.runtime_budget()
                .governed_state_budget
                .max_retained_runtime_skill_owners_per_scope,
        )
    }

    fn plan_runtime_skill_owner_records(
        &self,
        owning_scope: &RuntimeSkillOwningScope,
        records: Vec<RuntimeSkillOwnerRecord>,
    ) -> Result<MemoryStoreMutationPlan> {
        plan_runtime_skill_owner_upserts(
            self.config.store_platform.as_ref().ok_or_else(|| {
                Error::config("runtime_skill_owner_plan", "store platform is required")
            })?,
            &self.config.memory_space_id,
            owning_scope,
            records,
            self.runtime_budget()
                .governed_state_budget
                .max_retained_runtime_skill_owners_per_scope,
            self.runtime_budget()
                .governed_state_budget
                .max_runtime_skill_lineage_depth,
        )
    }

    /// Public inspection consumes the same immutable authority as recall. Raw
    /// snapshots remain private to mutation planning and exact CAS closure.
    fn read_public_runtime_skill_scope(
        &self,
        owning_scope: &RuntimeSkillOwningScope,
    ) -> Result<(
        crate::ProceduralLearningReadAvailabilityV1,
        Vec<RuntimeSkillOwnerRecord>,
    )> {
        self.runtime_skill_transaction_scope(owning_scope)?;
        if !self.procedural_subject_active() {
            return Ok((
                crate::ProceduralLearningReadAvailabilityV1::SubjectUnavailable,
                Vec::new(),
            ));
        }
        let budget = self.runtime_budget();
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config("runtime_skill_inspection", "store platform is required")
        })?;
        let outcome = store.with_recall_immutable_read_session(&budget, |context| {
            context.materialize_runtime_skill_scope(
                &self.config.memory_space_id,
                owning_scope,
                budget
                    .governed_state_budget
                    .max_retained_runtime_skill_owners_per_scope,
            )?;
            let view = context.take_materialized_view();
            let closure = view
                .runtime_skill_scope(&self.config.memory_space_id, owning_scope)
                .ok_or_else(|| {
                    Error::config(
                        "runtime_skill_inspection",
                        "exact scope was not materialized",
                    )
                })?;
            Ok((closure.read_availability(), closure.records().to_vec()))
        })?;
        Ok(outcome.output)
    }

    pub fn list_runtime_skills(
        &self,
        request: RuntimeSkillListRequest,
    ) -> Result<RuntimeSkillListReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self
                .execute_with_runtime_budget_lease(&lease, || self.list_runtime_skills(request));
        }
        self.ensure_visible("inspect.skills", self.capabilities.inspection)?;
        let (read_availability, records) =
            self.read_public_runtime_skill_scope(&request.owning_scope)?;
        let mut rows = Vec::new();
        let query = request
            .query
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_ascii_lowercase);

        for record in records {
            let summary = runtime_skill_summary(&record);
            if !request.include_disabled && !summary.enabled {
                continue;
            }
            if !request.include_retired
                && matches!(record.lifecycle.state, RuntimeSkillLifecycleState::Retired)
            {
                continue;
            }
            if !skill_matches_query(
                &summary,
                Some(&record.procedural_content.summary),
                Some(&record.procedural_content.procedure),
                query.as_deref(),
            ) {
                continue;
            }
            rows.push(summary);
        }

        rows.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| left.owner_id.cmp(&right.owner_id))
        });

        let total = rows.len();
        let active = rows
            .iter()
            .filter(|skill| skill.enabled && skill.status == "active")
            .count();
        let disabled_count = rows.iter().filter(|skill| !skill.enabled).count();
        let skills = if request.limit == 0 {
            Vec::new()
        } else {
            rows.into_iter().take(request.limit).collect()
        };
        self.audit("inspect.skills", true, "skill_list_completed");
        Ok(RuntimeSkillListReport {
            read_availability,
            total: read_availability.is_ready().then_some(total),
            active: read_availability.is_ready().then_some(active),
            disabled: read_availability.is_ready().then_some(disabled_count),
            runtime_skills: read_availability.is_ready().then_some(total),
            skills,
        })
    }

    pub fn get_runtime_skill(
        &self,
        request: RuntimeSkillDetailRequest,
    ) -> Result<RuntimeSkillDetailReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self
                .execute_with_runtime_budget_lease(&lease, || self.get_runtime_skill(request));
        }
        self.ensure_visible("inspect.skills", self.capabilities.inspection)?;
        if !request.locator.validate_for(&self.config.memory_space_id) {
            return Err(Error::invalid_input(
                "skill_detail",
                "runtime skill owner locator is invalid",
            ));
        }
        let (availability, records) =
            self.read_public_runtime_skill_scope(request.locator.owning_scope())?;
        if !availability.is_ready()
            && !records.iter().any(|record| {
                record.owner_ref.owner_id == request.locator.owner_id()
                    && record.owner_revision == request.locator.owner_revision()
            })
        {
            return Err(Error::Other {
                stage: "skill_detail",
                source: Box::new(crate::ProceduralLearningSdkError {
                    operation: crate::ProceduralLearningSdkOperation::ReadExperience,
                    key: crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
                    disposition: crate::ProceduralLearningSdkErrorDisposition::AuthorityRejected,
                }),
            });
        }
        let record =
            find_runtime_skill_record_for_locator(&records, &request.locator, "skill_detail")?;
        let summary = runtime_skill_summary(record);
        // This public field is canonical method content, not a Store export.
        // Source commitments and retained contribution directories stay private.
        let raw_content = serde_json::to_string_pretty(&record.procedural_content)
            .map_err(|error| Error::config("skill_detail", error.to_string()))?;
        let citations = record
            .intrinsic_contract
            .evidence_bindings
            .iter()
            .filter(|_| {
                !matches!(
                    record.creation_ref,
                    RuntimeSkillCreationRef::AgentToolExperiencePromotion { .. }
                )
            })
            .map(|binding| binding.safe_ref.clone())
            .collect();
        let lineage = record
            .lifecycle
            .lineage
            .predecessor
            .iter()
            .chain(record.lifecycle.lineage.successor.iter())
            .filter(|binding| {
                records.iter().any(|candidate| {
                    RuntimeSkillOwnerBinding::from_record(candidate)
                        .is_ok_and(|actual| actual == **binding)
                })
            })
            .map(|binding| format!("{}@{}", binding.owner_ref.owner_id, binding.owner_revision))
            .collect();
        self.audit("inspect.skills", true, "skill_detail_completed");
        Ok(RuntimeSkillDetailReport {
            summary,
            summary_text: record.procedural_content.summary.clone(),
            procedure_text: record.procedural_content.procedure.clone(),
            raw_content,
            citations,
            lineage,
            strategy_diffs: Vec::new(),
            source_chat_id: None,
            last_outcome_note: runtime_skill_last_outcome_note(record),
        })
    }

    pub fn edit_runtime_skill(
        &self,
        request: RuntimeSkillEditRequest,
    ) -> Result<RuntimeSkillMutationReport> {
        self.ensure_visible("write.skills", self.capabilities.write)?;
        let title = checked_non_empty(&request.title, "skill_edit", "title must not be empty")?;
        let topic = checked_non_empty(&request.topic, "skill_edit", "topic must not be empty")?;
        let summary =
            checked_non_empty(&request.summary, "skill_edit", "summary must not be empty")?;
        let procedure = checked_non_empty(
            &request.procedure,
            "skill_edit",
            "procedure must not be empty",
        )?;
        checked_non_empty(
            &request.edit_reason,
            "skill_edit",
            "edit reason must not be empty",
        )?;
        let snapshot = self.read_runtime_skill_locator_snapshot(&request.locator, "skill_edit")?;
        let previous =
            runtime_skill_record_for_locator(&snapshot, &request.locator, "skill_edit")?.clone();
        let content = RuntimeSkillProceduralContent {
            title: title.to_string(),
            topic: topic.to_string(),
            summary: summary.to_string(),
            procedure: procedure.to_string(),
        };
        if content == previous.procedural_content {
            let locator = RuntimeSkillOwnerLocator::from_record(&previous);
            return Ok(RuntimeSkillMutationReport {
                accepted: true,
                changed: false,
                previous_locator: locator.clone(),
                current_locator: locator,
                owner_id: previous.owner_ref.owner_id,
                operation: "runtime_skill.edit",
                reason: "runtime_skill_content_unchanged".to_string(),
            });
        }
        let next = previous.revise_procedural_content(content, request.observed_at)?;
        self.commit_runtime_skill_revision("runtime_skill.edit", &next)?;
        self.audit("write.skills", true, "runtime_skill_revision_created");
        Ok(RuntimeSkillMutationReport {
            accepted: true,
            changed: true,
            previous_locator: RuntimeSkillOwnerLocator::from_record(&previous),
            current_locator: RuntimeSkillOwnerLocator::from_record(&next),
            owner_id: next.owner_ref.owner_id,
            operation: "runtime_skill.edit",
            reason: "runtime_skill_revision_created".to_string(),
        })
    }

    pub fn set_runtime_skill_enabled(
        &self,
        request: RuntimeSkillSetEnabledRequest,
    ) -> Result<RuntimeSkillMutationReport> {
        self.ensure_visible("write.skills", self.capabilities.write)?;
        let snapshot =
            self.read_runtime_skill_locator_snapshot(&request.locator, "skill_set_enabled")?;
        let previous =
            runtime_skill_record_for_locator(&snapshot, &request.locator, "skill_set_enabled")?
                .clone();
        let availability = if request.enabled {
            RuntimeSkillAvailability::Enabled
        } else {
            RuntimeSkillAvailability::Disabled
        };
        let operation = if request.enabled {
            "skill.enable"
        } else {
            "skill.disable"
        };
        if previous.lifecycle.availability == availability {
            let locator = RuntimeSkillOwnerLocator::from_record(&previous);
            return Ok(RuntimeSkillMutationReport {
                accepted: true,
                changed: false,
                previous_locator: locator.clone(),
                current_locator: locator,
                owner_id: previous.owner_ref.owner_id,
                operation,
                reason: "runtime_skill_availability_unchanged".to_string(),
            });
        }
        let next = previous.revise_availability(availability, request.observed_at)?;
        self.commit_runtime_skill_revision("runtime_skill.set_enabled", &next)?;
        self.audit("write.skills", true, "runtime_skill_availability_revised");
        Ok(RuntimeSkillMutationReport {
            accepted: true,
            changed: true,
            previous_locator: RuntimeSkillOwnerLocator::from_record(&previous),
            current_locator: RuntimeSkillOwnerLocator::from_record(&next),
            owner_id: next.owner_ref.owner_id,
            operation,
            reason: "runtime_skill_availability_revised".to_string(),
        })
    }

    pub fn retire_runtime_skill(
        &self,
        request: RuntimeSkillRetireRequest,
    ) -> Result<RuntimeSkillMutationReport> {
        self.ensure_visible("write.skills", self.capabilities.write)?;
        let snapshot =
            self.read_runtime_skill_locator_snapshot(&request.locator, "skill_retire")?;
        let previous =
            runtime_skill_record_for_locator(&snapshot, &request.locator, "skill_retire")?.clone();
        if previous.lifecycle.state == RuntimeSkillLifecycleState::Retired {
            let locator = RuntimeSkillOwnerLocator::from_record(&previous);
            return Ok(RuntimeSkillMutationReport {
                accepted: true,
                changed: false,
                previous_locator: locator.clone(),
                current_locator: locator,
                owner_id: previous.owner_ref.owner_id,
                operation: "runtime_skill.retire",
                reason: "runtime_skill_already_retired".to_string(),
            });
        }
        let next = previous.retire(request.observed_at)?;
        self.commit_runtime_skill_revision("runtime_skill.retire", &next)?;
        self.audit("write.skills", true, "runtime_skill_retired");
        Ok(RuntimeSkillMutationReport {
            accepted: true,
            changed: true,
            previous_locator: RuntimeSkillOwnerLocator::from_record(&previous),
            current_locator: RuntimeSkillOwnerLocator::from_record(&next),
            owner_id: next.owner_ref.owner_id,
            operation: "runtime_skill.retire",
            reason: "runtime_skill_retired".to_string(),
        })
    }

    pub fn recall(&self, request: MemoryRecallRequest) -> Result<MemoryRecallReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || self.recall(request));
        }
        self.recall_with_feature_flags(
            request,
            RecallFeatureFlags::default(),
            RecallReadPurpose::Query,
            RuntimeLifecycleTrigger::SdkCall,
        )
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn p8_semantic_closure_execution_v2(
        &self,
        request: crate::P8SemanticOffRunRequest,
    ) -> Result<crate::P8SemanticClosureExecutionV2> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.p8_semantic_closure_execution_v2(request)
            });
        }
        let (recall, forgetting_pre_operation) = request.into_parts();
        let closure = self.production_recall_closure(
            recall,
            RecallReadPurpose::Query,
            RuntimeLifecycleTrigger::SdkCall,
        )?;
        let mut provider_safe_materials = closure
            .long_term
            .p8_counterfactual_inputs
            .iter()
            .map(crate::P8SemanticLongTermCounterfactualInput::provider_safe_material)
            .collect::<Vec<_>>();
        for item in &closure.procedural {
            if item
                .report
                .drop_reasons
                .contains(&RuntimeSkillDeliveryDropReason::PrivacyBlocked)
            {
                continue;
            }
            let Some(material) = item.material.as_ref() else {
                continue;
            };
            provider_safe_materials.push(crate::p8_procedural_provider_safe_material(
                runtime_skill_projection_candidate_ref(&item.plan)?.as_str(),
                render_runtime_skill_provider_content(material.provider_content()),
            )?);
        }
        provider_safe_materials.sort_by(|left, right| left.0.cmp(&right.0));
        let long_term_counterfactual_inputs = closure.long_term.p8_counterfactual_inputs;
        let baseline = closure
            .report
            .governed_operator_report
            .expect("production recall closure finalizes its safe operator report");
        let report = crate::P8SemanticOffRunReport::from_single_production_closure(
            baseline,
            forgetting_pre_operation,
            long_term_counterfactual_inputs,
            closure.p8_no_execution_authority,
        );
        let failures = report.validate_contract();
        if !failures.is_empty() {
            return Err(Error::config(
                "p8_semantic_closure_execution_v2",
                format!("safe off-run report failed exact closure: {failures:?}"),
            ));
        }
        crate::P8SemanticClosureExecutionV2::from_single_production_closure(
            report,
            provider_safe_materials,
        )
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn p8_semantic_off_run(
        &self,
        request: crate::P8SemanticOffRunRequest,
    ) -> Result<crate::P8SemanticOffRunReport> {
        self.execute_p8_semantic_off_run(request)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn execute_p8_semantic_off_run(
        &self,
        request: crate::P8SemanticOffRunRequest,
    ) -> Result<crate::P8SemanticOffRunReport> {
        let execution = self.p8_semantic_closure_execution_v2(request)?;
        Ok(execution.off_run_report().clone())
    }
}

mod persona_learning;

mod procedural;

mod soul_store_adapters;
#[allow(unused_imports)]
use self::soul_store_adapters::canonical_memory_write_operation_request;
#[allow(unused_imports)]
use self::soul_store_adapters::checked_safe_count;
#[allow(unused_imports)]
use self::soul_store_adapters::continuity_snapshot_plan_changed;
#[allow(unused_imports)]
use self::soul_store_adapters::continuity_snapshot_plan_changed_count;
#[allow(unused_imports)]
use self::soul_store_adapters::continuity_snapshot_restored_layers;
#[allow(unused_imports)]
use self::soul_store_adapters::continuity_snapshot_without_soul_owned_layers;
#[allow(unused_imports)]
use self::soul_store_adapters::json_precondition;
#[allow(unused_imports)]
use self::soul_store_adapters::map_relationship_source_store_failure;
#[allow(unused_imports)]
use self::soul_store_adapters::map_subject_soul_store_failure;
#[allow(unused_imports)]
use self::soul_store_adapters::merge_blob_preconditions;
#[allow(unused_imports)]
use self::soul_store_adapters::relationship_source_error_disposition;
#[allow(unused_imports)]
use self::soul_store_adapters::relationship_source_repair_error;
#[allow(unused_imports)]
use self::soul_store_adapters::relationship_source_sdk_error;
#[allow(unused_imports)]
use self::soul_store_adapters::runtime_skill_dispatch_required;
#[allow(unused_imports)]
use self::soul_store_adapters::subject_soul_error_disposition;
#[allow(unused_imports)]
use self::soul_store_adapters::subject_soul_sdk_error;
#[allow(unused_imports)]
use self::soul_store_adapters::validate_public_memory_write_authority;
#[allow(unused_imports)]
use self::soul_store_adapters::validate_recall_index_entry_namespaces;
#[allow(unused_imports)]
use self::soul_store_adapters::EvalRecallAblationBaseline;
#[allow(unused_imports)]
use self::soul_store_adapters::EvalRecallAblationOffRun;
#[allow(unused_imports)]
use self::soul_store_adapters::EvalRecallAblationSlicePlan;
#[allow(unused_imports)]
use self::soul_store_adapters::EvalRecallStageDiagnosticInput;
#[allow(unused_imports)]
use self::soul_store_adapters::FacetRecallBuildContext;
#[allow(unused_imports)]
use self::soul_store_adapters::GovernedLongTermMemoryReadView;
#[allow(unused_imports)]
use self::soul_store_adapters::LongTermCandidateDraftPair;
#[allow(unused_imports)]
use self::soul_store_adapters::LongTermDraftPolicyFilter;
#[allow(unused_imports)]
use self::soul_store_adapters::LongTermMutationExecution;
#[allow(unused_imports)]
use self::soul_store_adapters::MaterializedLongTermRecallClosure;
#[allow(unused_imports)]
use self::soul_store_adapters::MaterializedLongTermRecallState;
#[allow(unused_imports)]
use self::soul_store_adapters::MaterializedProductionRecall;
#[allow(unused_imports)]
use self::soul_store_adapters::MaterializedRuntimeSkillProjection;
#[allow(unused_imports)]
pub use self::soul_store_adapters::MemoryAuditEvent;
#[allow(unused_imports)]
pub use self::soul_store_adapters::MemoryAuditSink;
#[allow(unused_imports)]
pub use self::soul_store_adapters::MemoryClock;
#[allow(unused_imports)]
use self::soul_store_adapters::MemoryMutationExecutionContext;
#[allow(unused_imports)]
pub use self::soul_store_adapters::MemoryScope;
#[allow(unused_imports)]
pub(crate) use self::soul_store_adapters::MemoryStoreMutationPlan;
#[allow(unused_imports)]
use self::soul_store_adapters::MemoryWriteTransactionCommit;
#[allow(unused_imports)]
pub use self::soul_store_adapters::NoopMemoryAuditSink;
#[allow(unused_imports)]
use self::soul_store_adapters::ProceduralFeedbackApplicationPlan;
#[allow(unused_imports)]
use self::soul_store_adapters::ProductionRecallClosure;
#[allow(unused_imports)]
use self::soul_store_adapters::ProductionRecallReadViewMaterialization;
#[allow(unused_imports)]
use self::soul_store_adapters::RecallDeliveryBuildContext;
#[allow(unused_imports)]
use self::soul_store_adapters::RecallExactClosureEvidence;
#[allow(unused_imports)]
use self::soul_store_adapters::RecallImmutableSessionBinding;
#[allow(unused_imports)]
use self::soul_store_adapters::RecallOperationAuthoritySnapshot;
#[allow(unused_imports)]
use self::soul_store_adapters::RecallPrivacyBuildContext;
#[allow(unused_imports)]
use self::soul_store_adapters::RejectingContinuitySoulImportStore;
#[allow(unused_imports)]
use self::soul_store_adapters::RuntimeSkillMaterializerDispatchReceipt;
#[allow(unused_imports)]
use self::soul_store_adapters::RuntimeSkillMaterializerObservation;
#[allow(unused_imports)]
use self::soul_store_adapters::RuntimeSkillRecallMaterializerResolver;
#[allow(unused_imports)]
pub use self::soul_store_adapters::SystemMemoryClock;
#[allow(unused_imports)]
use self::soul_store_adapters::ValidatedRecallManifestClosure;
#[allow(unused_imports)]
use self::soul_store_adapters::EVAL_RECALL_ABLATION_METHOD;
mod planning_soul_stores;
#[allow(unused_imports)]
use self::planning_soul_stores::build_governed_safe_reports;
#[allow(unused_imports)]
use self::planning_soul_stores::checked_increment;
#[allow(unused_imports)]
use self::planning_soul_stores::enforce_historical_obsolete_decision_budget;
#[cfg(test)]
#[allow(unused_imports)]
use self::planning_soul_stores::ensure_historical_as_of_profile_participation;
#[allow(unused_imports)]
use self::planning_soul_stores::is_subject_soul_generation_layer_namespace;
#[allow(unused_imports)]
use self::planning_soul_stores::public_safe_runtime_skill_delivery_views;
#[allow(unused_imports)]
use self::planning_soul_stores::runtime_skill_deep_premise_sources_allowed;
#[allow(unused_imports)]
use self::planning_soul_stores::safe_owner_revision_ref;
#[allow(unused_imports)]
use self::planning_soul_stores::self_runtime_initial_effects_from_private_garden_mutations;
#[allow(unused_imports)]
use self::planning_soul_stores::self_runtime_relationship_owned_soul_scope_id;
#[allow(unused_imports)]
use self::planning_soul_stores::self_runtime_relationship_scope_id;
#[allow(unused_imports)]
use self::planning_soul_stores::self_runtime_subject_owned_soul_scope_id;
#[allow(unused_imports)]
use self::planning_soul_stores::self_runtime_subject_soul_scope_id;
#[allow(unused_imports)]
use self::planning_soul_stores::validate_materialized_long_term_recall_closure;
#[allow(unused_imports)]
use self::planning_soul_stores::validate_subject_soul_generation_layer_document_body;
#[allow(unused_imports)]
use self::planning_soul_stores::MaterializedGovernedLongTermMemoryReadView;
#[allow(unused_imports)]
use self::planning_soul_stores::PlanningSubjectSoulGenerationStores;
#[allow(unused_imports)]
use self::planning_soul_stores::PostTurnPrivateGardenPlanningInput;
#[allow(unused_imports)]
use self::planning_soul_stores::PostTurnSelfRuntimePlan;
#[allow(unused_imports)]
use self::planning_soul_stores::PostTurnSelfRuntimePlanningInput;
#[allow(unused_imports)]
use self::planning_soul_stores::ProjectionContextInput;
#[allow(unused_imports)]
use self::planning_soul_stores::SubjectSoulAutonomousPlanningBase;
#[allow(unused_imports)]
use self::planning_soul_stores::SubjectSoulAutonomousStoreMutationInput;
#[allow(unused_imports)]
use self::planning_soul_stores::SubjectSoulGenerationLayerMutationRequestV1;
#[allow(unused_imports)]
use self::planning_soul_stores::VerifiedSubjectSoulProjectionStores;
#[allow(unused_imports)]
use self::planning_soul_stores::VerifiedSubjectSoulRelationshipRuntimeStore;
mod runtime_core_ops;
#[allow(unused_imports)]
use self::runtime_core_ops::effective_subject_soul_projection_selector;
#[allow(unused_imports)]
use self::runtime_core_ops::render_governed_subject_soul_summary;
mod archive_and_export_ops;
#[cfg(feature = "sqlite-store")]
mod archive_stream;
#[cfg(feature = "sqlite-store")]
pub use archive_stream::MemorySpaceArchiveStreamReport;
mod conversation_catalog;
mod evidence_matching_helpers;
mod formatting_helpers;
mod governance_worker_ops;
mod governed_knowledge_ops;
mod projection_audit_helpers;
mod projection_execution_ops;
mod recall_execution_ops;
mod recall_ranking_helpers;
mod soul_lifecycle_ops;
mod transcript_and_control_ops;
mod transcript_index_helpers;
mod turn_and_write_ops;
#[allow(unused_imports)]
use self::transcript_index_helpers::bind_control_audit_transaction_id;
#[allow(unused_imports)]
use self::transcript_index_helpers::build_llm_runtime_projection_envelope;
#[allow(unused_imports)]
use self::transcript_index_helpers::canonical_turn_delta_from_transcript;
#[allow(unused_imports)]
use self::transcript_index_helpers::long_term_governance_policy_blocks_future_write;
#[allow(unused_imports)]
use self::transcript_index_helpers::memory_governance_policy_report_from_core;
#[allow(unused_imports)]
use self::transcript_index_helpers::memory_long_term_affected_facet_doc;
#[allow(unused_imports)]
use self::transcript_index_helpers::memory_long_term_mutation_report_from_core;
#[allow(unused_imports)]
use self::transcript_index_helpers::reconcile_bound_long_term_control_report;
#[allow(unused_imports)]
use self::transcript_index_helpers::runtime_inferred_long_term_source_scope;
#[allow(unused_imports)]
use self::transcript_index_helpers::runtime_long_term_policy_matches_draft;
#[allow(unused_imports)]
use self::transcript_index_helpers::semantic_report_from_atomic_refresh;
#[allow(unused_imports)]
use self::transcript_index_helpers::GovernanceDisclosureHttpClient;
#[allow(unused_imports)]
use self::transcript_index_helpers::RuntimeLongTermDraftAdmissionPolicy;
mod builder_and_inspector;
#[allow(unused_imports)]
use self::builder_and_inspector::attach_agent_skill_hints_to_runtime_projection;
#[allow(unused_imports)]
use self::builder_and_inspector::attach_agent_tool_hints_to_runtime_projection;
#[allow(unused_imports)]
use self::builder_and_inspector::attach_external_grounded_snippets_to_runtime_projection;
#[allow(unused_imports)]
use self::builder_and_inspector::attach_recall_evidence_capsules_to_runtime_projection;
#[allow(unused_imports)]
use self::builder_and_inspector::attach_runtime_skill_projection_materials;
#[allow(unused_imports)]
use self::builder_and_inspector::build_private_disclosure_integrity_report;
#[allow(unused_imports)]
use self::builder_and_inspector::build_projection_audit;
#[allow(unused_imports)]
use self::builder_and_inspector::build_projection_delivery_digest_manifest;
#[allow(unused_imports)]
use self::builder_and_inspector::build_projection_faithfulness_check;
#[allow(unused_imports)]
use self::builder_and_inspector::build_projection_surface_set;
#[allow(unused_imports)]
use self::builder_and_inspector::build_subject_projection_report;
#[allow(unused_imports)]
use self::builder_and_inspector::forbidden_private_marker_count;
#[allow(unused_imports)]
use self::builder_and_inspector::governed_evidence_document_excerpt;
#[allow(unused_imports)]
use self::builder_and_inspector::private_disclosure_surface_report;
#[allow(unused_imports)]
use self::builder_and_inspector::projection_delivery_content_sha256;
#[allow(unused_imports)]
use self::builder_and_inspector::projection_faithfulness_claims;
#[allow(unused_imports)]
use self::builder_and_inspector::projection_visible_source_span;
#[allow(unused_imports)]
use self::builder_and_inspector::render_bounded_llm_runtime_projection_envelope;
#[allow(unused_imports)]
use self::builder_and_inspector::render_bounded_llm_runtime_projection_envelope_with_spans;
#[allow(unused_imports)]
use self::builder_and_inspector::render_llm_runtime_projection_envelope;
#[allow(unused_imports)]
use self::builder_and_inspector::render_llm_runtime_projection_envelope_with_spans;
#[allow(unused_imports)]
use self::builder_and_inspector::render_runtime_skill_provider_content;
#[allow(unused_imports)]
use self::builder_and_inspector::render_runtime_source_block;
#[allow(unused_imports)]
use self::builder_and_inspector::render_runtime_source_blocks;
#[allow(unused_imports)]
use self::builder_and_inspector::render_subject_expression;
#[allow(unused_imports)]
use self::builder_and_inspector::render_subject_line;
#[allow(unused_imports)]
use self::builder_and_inspector::runtime_disclosure_protocol_report;
#[allow(unused_imports)]
use self::builder_and_inspector::runtime_projection_source_blocks;
#[allow(unused_imports)]
use self::builder_and_inspector::runtime_skill_projection_block_matches;
#[allow(unused_imports)]
use self::builder_and_inspector::soul_life_projection_report;
#[allow(unused_imports)]
use self::builder_and_inspector::upsert_recall_capsule_projection_block;
#[allow(unused_imports)]
use self::builder_and_inspector::work_integrity_report;
#[allow(unused_imports)]
use self::builder_and_inspector::FacetRecallCandidate;
#[allow(unused_imports)]
use self::builder_and_inspector::GovernedRecallOwnerMaterial;
#[allow(unused_imports)]
use self::builder_and_inspector::LoadedMemoryGraphClosure;
#[allow(unused_imports)]
use self::builder_and_inspector::ProjectionAuditInput;
#[allow(unused_imports)]
use self::builder_and_inspector::RecallFeatureFlags;
#[allow(unused_imports)]
use self::builder_and_inspector::RecallReadPurpose;
#[allow(unused_imports)]
use self::builder_and_inspector::RuntimeFacetRecallReport;
#[allow(unused_imports)]
use self::builder_and_inspector::RuntimeProjectionVisibleSpan;
#[allow(unused_imports)]
use self::builder_and_inspector::RuntimeRecallGraphReport;
mod recall_capsule_helpers;
#[allow(unused_imports)]
use self::recall_capsule_helpers::append_recall_report_graph_anchor_evidence;
#[allow(unused_imports)]
use self::recall_capsule_helpers::append_recall_report_graph_evidence;
#[allow(unused_imports)]
use self::recall_capsule_helpers::build_eval_candidate_pool;
#[allow(unused_imports)]
use self::recall_capsule_helpers::build_eval_recall_candidates;
#[allow(unused_imports)]
use self::recall_capsule_helpers::build_eval_recall_evidence_ref_index;
#[allow(unused_imports)]
use self::recall_capsule_helpers::build_eval_recall_rendered_candidates;
#[allow(unused_imports)]
use self::recall_capsule_helpers::build_facet_coverage_selection_report;
#[allow(unused_imports)]
use self::recall_capsule_helpers::build_facet_graph_evidence;
#[allow(unused_imports)]
use self::recall_capsule_helpers::build_facet_rank_fusion_report;
#[allow(unused_imports)]
use self::recall_capsule_helpers::build_facet_rank_order_selection_report;
#[allow(unused_imports)]
use self::recall_capsule_helpers::build_graph_facet_propagation_context;
#[allow(unused_imports)]
use self::recall_capsule_helpers::build_memory_graph_index_report;
#[allow(unused_imports)]
use self::recall_capsule_helpers::build_recall_graph_report;
#[allow(unused_imports)]
use self::recall_capsule_helpers::canonical_eval_recall_evidence_groups;
#[allow(unused_imports)]
use self::recall_capsule_helpers::canonicalize_public_graph_evidence_refs;
#[allow(unused_imports)]
use self::recall_capsule_helpers::eval_recall_candidate_evidence_bindings;
#[allow(unused_imports)]
use self::recall_capsule_helpers::eval_recall_candidate_evidence_refs;
#[allow(unused_imports)]
use self::recall_capsule_helpers::eval_recall_candidate_ids;
#[allow(unused_imports)]
use self::recall_capsule_helpers::evidence_ref_view;
#[allow(unused_imports)]
use self::recall_capsule_helpers::facet_coverage_passthrough_report;
#[allow(unused_imports)]
use self::recall_capsule_helpers::facet_doc_visible_to_runtime;
#[allow(unused_imports)]
use self::recall_capsule_helpers::facet_matches_query;
#[allow(unused_imports)]
use self::recall_capsule_helpers::facet_rank_fusion_unavailable_report;
#[allow(unused_imports)]
use self::recall_capsule_helpers::filter_temporal_graph_for_index;
#[allow(unused_imports)]
use self::recall_capsule_helpers::graph_candidate_evidence_ref_index;
#[allow(unused_imports)]
use self::recall_capsule_helpers::insert_selected_eval_recall_evidence_binding;
#[allow(unused_imports)]
use self::recall_capsule_helpers::load_memory_graph_closure;
#[allow(unused_imports)]
use self::recall_capsule_helpers::merge_recall_graph_evidence_by_candidate_ids;
#[allow(unused_imports)]
use self::recall_capsule_helpers::merged_candidate_owner_refs;
#[allow(unused_imports)]
use self::recall_capsule_helpers::one_based_rank;
#[allow(unused_imports)]
use self::recall_capsule_helpers::opaque_governed_source_key_view;
#[allow(unused_imports)]
use self::recall_capsule_helpers::parse_runtime_query_facets;
#[allow(unused_imports)]
use self::recall_capsule_helpers::persistent_graph_integrity_incident;
#[allow(unused_imports)]
use self::recall_capsule_helpers::project_persistent_graph_to_owner_candidates;
#[allow(unused_imports)]
use self::recall_capsule_helpers::public_safe_recall_graph_report;
#[allow(unused_imports)]
use self::recall_capsule_helpers::push_recall_graph_evidence;
#[allow(unused_imports)]
use self::recall_capsule_helpers::push_unique_eval_candidate;
#[allow(unused_imports)]
use self::recall_capsule_helpers::push_unique_string;
#[allow(unused_imports)]
use self::recall_capsule_helpers::read_memory_graph_scope_manifest;
#[allow(unused_imports)]
use self::recall_capsule_helpers::read_required_graph_docs;
#[allow(unused_imports)]
use self::recall_capsule_helpers::recall_graph_candidate_ids;
#[allow(unused_imports)]
use self::recall_capsule_helpers::record_index_graph_input_counts;
#[allow(unused_imports)]
use self::recall_capsule_helpers::redacted_evidence_ref_view;
#[allow(unused_imports)]
use self::recall_capsule_helpers::require_rendered_eval_recall_bindings_match_selected;
#[allow(unused_imports)]
use self::recall_capsule_helpers::require_rendered_eval_recall_evidence_subset;
#[allow(unused_imports)]
use self::recall_capsule_helpers::retain_unique_recall_graph_evidence;
#[allow(unused_imports)]
use self::recall_capsule_helpers::rrf_score;
#[allow(unused_imports)]
use self::recall_capsule_helpers::runtime_recall_graph_anchor_evidence;
#[allow(unused_imports)]
use self::recall_capsule_helpers::runtime_recall_graph_source_evidence;
#[allow(unused_imports)]
use self::recall_capsule_helpers::selected_recall_candidates;
#[allow(unused_imports)]
use self::recall_capsule_helpers::unavailable_memory_facet_index_report;
#[allow(unused_imports)]
use self::recall_capsule_helpers::validate_selected_graph_dependencies;
#[allow(unused_imports)]
use self::recall_capsule_helpers::working_recall_candidate_owner_refs;
#[allow(unused_imports)]
use self::recall_capsule_helpers::GraphClosureLoadLimits;
#[allow(unused_imports)]
use self::recall_capsule_helpers::GraphClosureRewritePlan;
#[allow(unused_imports)]
use self::recall_capsule_helpers::PersistentRecallGraphLoadReport;
#[allow(unused_imports)]
pub(crate) use self::recall_capsule_helpers::RuntimeKnownJsonDoc;
#[allow(unused_imports)]
pub(crate) use self::recall_capsule_helpers::RuntimeKnownJsonRead;
mod archive_transfer_helpers;
#[allow(unused_imports)]
use self::archive_transfer_helpers::augment_eval_gold_match;
#[allow(unused_imports)]
use self::archive_transfer_helpers::build_eval_recall_candidate;
#[allow(unused_imports)]
use self::archive_transfer_helpers::build_eval_recall_facet_stage_diagnostics;
#[allow(unused_imports)]
use self::archive_transfer_helpers::build_eval_recall_loss_ledger;
#[allow(unused_imports)]
use self::archive_transfer_helpers::build_eval_recall_metrics;
#[allow(unused_imports)]
use self::archive_transfer_helpers::build_eval_recall_stage_diagnostics;
#[allow(unused_imports)]
use self::archive_transfer_helpers::canonicalize_eval_benchmark_context;
#[allow(unused_imports)]
use self::archive_transfer_helpers::canonicalize_procedural_selections;
#[allow(unused_imports)]
use self::archive_transfer_helpers::delivered_task_learning_selections;
#[allow(unused_imports)]
use self::archive_transfer_helpers::duplicate_string_count;
#[allow(unused_imports)]
use self::archive_transfer_helpers::eval_evidence_ref_matches;
#[allow(unused_imports)]
use self::archive_transfer_helpers::eval_recall_ablation_delivery_affected_candidate_count;
#[allow(unused_imports)]
use self::archive_transfer_helpers::eval_recall_ablation_delivery_contribution_proven;
#[allow(unused_imports)]
use self::archive_transfer_helpers::eval_recall_candidate_evidence_groups_by_id;
#[allow(unused_imports)]
use self::archive_transfer_helpers::eval_recall_evidence_hit_score;
#[allow(unused_imports)]
use self::archive_transfer_helpers::evidence_document_put_mutation;
#[allow(unused_imports)]
use self::archive_transfer_helpers::evidence_rank_in_candidates;
#[allow(unused_imports)]
use self::archive_transfer_helpers::evidence_source_ref_put_mutation;
#[allow(unused_imports)]
use self::archive_transfer_helpers::first_non_empty;
#[allow(unused_imports)]
use self::archive_transfer_helpers::graph_candidate_distance;
#[allow(unused_imports)]
use self::archive_transfer_helpers::graph_delete_json;
#[allow(unused_imports)]
use self::archive_transfer_helpers::graph_distance_to_gold;
#[allow(unused_imports)]
use self::archive_transfer_helpers::graph_put_json;
#[allow(unused_imports)]
use self::archive_transfer_helpers::matched_evidence_for_k;
#[allow(unused_imports)]
use self::archive_transfer_helpers::matching_evidence_candidates;
#[allow(unused_imports)]
use self::archive_transfer_helpers::mean_reciprocal_rank_bps;
#[allow(unused_imports)]
use self::archive_transfer_helpers::memory_graph_closure_delete_mutations;
#[allow(unused_imports)]
use self::archive_transfer_helpers::memory_graph_closure_preconditions;
#[allow(unused_imports)]
use self::archive_transfer_helpers::memory_graph_manifest_precondition;
#[allow(unused_imports)]
use self::archive_transfer_helpers::missing_evidence_for_k;
#[allow(unused_imports)]
use self::archive_transfer_helpers::missing_from_expected;
#[allow(unused_imports)]
use self::archive_transfer_helpers::projection_id;
#[allow(unused_imports)]
use self::archive_transfer_helpers::projection_section_audits;
#[allow(unused_imports)]
use self::archive_transfer_helpers::projection_source_audit;
#[allow(unused_imports)]
use self::archive_transfer_helpers::projection_source_audits;
#[allow(unused_imports)]
use self::archive_transfer_helpers::recall_render_drop_reason_label;
#[allow(unused_imports)]
use self::archive_transfer_helpers::render_eval_recall_block_preview;
#[allow(unused_imports)]
use self::archive_transfer_helpers::render_runtime_awareness_block;
#[allow(unused_imports)]
use self::archive_transfer_helpers::render_user_local_time_line;
#[allow(unused_imports)]
use self::archive_transfer_helpers::runtime_projection_section_chars;
#[allow(unused_imports)]
use self::archive_transfer_helpers::signed_count_delta;
#[allow(unused_imports)]
use self::archive_transfer_helpers::temporal_memory_graph_plan_mutations;
#[allow(unused_imports)]
use self::archive_transfer_helpers::TemporalMemoryGraphPlannedMutations;
#[allow(unused_imports)]
use self::archive_transfer_helpers::MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE;
#[allow(unused_imports)]
use self::archive_transfer_helpers::MEMORY_GRAPH_BACKLINK_NAMESPACE;
#[allow(unused_imports)]
use self::archive_transfer_helpers::MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE;
#[allow(unused_imports)]
use self::archive_transfer_helpers::MEMORY_GRAPH_EDGE_NAMESPACE;
#[allow(unused_imports)]
use self::archive_transfer_helpers::MEMORY_GRAPH_INDEX_NAMESPACE;
#[allow(unused_imports)]
use self::archive_transfer_helpers::MEMORY_GRAPH_MANIFEST_NAMESPACE;
#[allow(unused_imports)]
use self::archive_transfer_helpers::MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE;
#[allow(unused_imports)]
use self::archive_transfer_helpers::MEMORY_GRAPH_NODE_NAMESPACE;
#[allow(unused_imports)]
use self::archive_transfer_helpers::MEMORY_GRAPH_REVISION_NAMESPACE;
mod continuity_and_hygiene_helpers;
mod conversation_compaction;
mod transcript_materialization;
mod transcript_session;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::apply_transcript_governance_budget_to_slice;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::apply_transcript_lifecycle_budget;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::apply_transcript_repair_budget;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::assistant_content;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::bound_text_for_budget;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::candidate_derived_memory_ref_mutation;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::checked_next_persisted_revision;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::checked_non_empty;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::compact_runtime_projection_content;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::current_resource_unix_secs;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::fnv1a64;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::latest_user_content;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::long_term_control_operation;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::max_pressure;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::memory_operation_visibility_bits;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::memory_write_transaction_report;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::plan_private_garden_derived_memory_ref_mutations;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::plan_soul_handoff_derived_memory_ref_mutations;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::projection_source_runtime_text;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::prompt_context_hit_count;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::redacted_transcript_candidate_slice;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::redacted_transcript_message_by_id;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::redacted_transcript_slice_to_session_messages;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::redacted_transcript_slice_to_session_records;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::reject_legacy_governance_queue;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::runtime_awareness_profile_label;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::sanitize_transcript_lifecycle_report_for_view;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::semantic_report_from_maintenance;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::session_message_from_transcript_message;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::session_record_from_transcript_message;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::sha256_field_digest;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::transcript_attr_rejection;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::transcript_attr_write_redaction_reason;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::transcript_attr_write_redactions_preview;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::transcript_derived_ref_storage_key;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::transcript_message_by_id;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::transcript_record_matches_search_lifecycle;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::transcript_redaction_reasons;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::transcript_replay_limit;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::truncate_to_byte_boundary;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::truncate_to_char_count;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::truncate_transcript_attrs_for_budget;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::validate_planned_derived_ref_matches_key;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::validate_timeline_anchor_subject;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::validate_transcript_attr_write_request;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::validate_transcript_candidate_head;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::validate_transcript_candidate_records;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::validate_turn_scope;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::validated_planning_actor_subject_id;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::validated_planning_transition_actor_subject_id;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::working_recall_hit_count;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::LongTermMemoryRefreshTransactionContext;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::MemoryLongTermExtractionTransactionPlan;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::PlanningLongTermMemoryStore;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::PlanningLongTermTransitionIntent;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::PlanningLongTermVersionIntent;
#[allow(unused_imports)]
use self::continuity_and_hygiene_helpers::REL_PATH_DEFERRED_GOVERNANCE_JOBS;
#[allow(unused_imports)]
use self::transcript_session::TranscriptBackedSessionStore;
#[allow(unused_imports)]
use self::transcript_session::TranscriptKeyUnavailableSessionStore;
mod planning_long_term_store;
#[allow(unused_imports)]
use self::planning_long_term_store::plan_owner_writes;
#[allow(unused_imports)]
use self::planning_long_term_store::read_runtime_skill_scope_snapshot;
#[allow(unused_imports)]
use self::planning_long_term_store::LongTermOwnerPlanningContext;
#[allow(unused_imports)]
use self::planning_long_term_store::P8UnavailableRuntimeSkillStorage;
#[allow(unused_imports)]
use self::planning_long_term_store::RuntimeSkillScopeSnapshot;
mod operator_surface_helpers;
#[allow(unused_imports)]
use self::operator_surface_helpers::candidate_transcript_evidence_refs;
#[allow(unused_imports)]
use self::operator_surface_helpers::find_runtime_skill_record_for_locator;
#[allow(unused_imports)]
use self::operator_surface_helpers::long_term_extraction_state_mutation;
#[allow(unused_imports)]
use self::operator_surface_helpers::plan_control_writes;
#[allow(unused_imports)]
use self::operator_surface_helpers::plan_runtime_skill_owner_upserts;
#[allow(unused_imports)]
use self::operator_surface_helpers::planned_json_put;
#[allow(unused_imports)]
use self::operator_surface_helpers::private_garden_doc_record;
#[allow(unused_imports)]
use self::operator_surface_helpers::private_garden_storage_key;
#[allow(unused_imports)]
use self::operator_surface_helpers::private_garden_storage_key_prefix;
#[allow(unused_imports)]
use self::operator_surface_helpers::runtime_skill_last_outcome_note;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::operator_surface_helpers::runtime_skill_owner_mutation_count;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::operator_surface_helpers::runtime_skill_owner_record_from_governed_write;
#[allow(unused_imports)]
use self::operator_surface_helpers::runtime_skill_record_for_locator;
#[allow(unused_imports)]
use self::operator_surface_helpers::runtime_skill_summary;
#[allow(unused_imports)]
use self::operator_surface_helpers::skill_matches_query;
#[allow(unused_imports)]
use self::operator_surface_helpers::stable_hash_hex;
#[allow(unused_imports)]
use self::operator_surface_helpers::transcript_evidence_refs_from_display_citations;
#[allow(unused_imports)]
pub use self::operator_surface_helpers::MemoryRuntimeBuilder;
mod runtime_builder_ops;
mod runtime_unit_tests;

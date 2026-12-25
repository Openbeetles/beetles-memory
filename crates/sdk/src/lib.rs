//! Public SDK facade for Beetle Memory.
//!
//! Raw persistence capabilities are deliberately absent from the host API.
//!
//! ```compile_fail
//! use bm_store::StoreMutationBatch;
//!
//! fn main() {
//!     let _: Option<StoreMutationBatch> = None;
//! }
//! ```
//!
//! ```compile_fail
//! use bm_sdk::{Platform, StorePlatform, StoreSnapshot};
//!
//! fn main() {
//!     let _: Option<(StorePlatform, StoreSnapshot)> = None;
//! }
//! ```
//!
//! ```compile_fail
//! use bm_sdk::MemorySpaceMigrateApplyRequest;
//!
//! fn main() {
//!     let MemorySpaceMigrateApplyRequest { snapshot, .. } = todo!();
//!     let _ = snapshot;
//! }
//! ```
//!
//! Production callers must use the runtime-owned memory-space operations.
//!
//! ```compile_fail
//! use bm_sdk::ProceduralMemoryDeliveryReport;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::RuntimeSkillHit;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::recall_procedural_memory;
//! fn main() {}
//! ```
//!
//! Subject Soul lifecycle planning, owned-document envelopes, and generation
//! layer mutation capabilities are sealed inside Core/SDK owners. Hosts use
//! the typed lifecycle request/report surface and cannot submit raw Soul JSON.
//!
//! ```compile_fail
//! use bm_sdk::SubjectSoulOwnedDocumentV1;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::SubjectSoulGenerationLayerMutationRequestV1;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! # use bm_sdk::MemoryRuntime;
//! fn cannot_extract_internal_soul_capability(runtime: &MemoryRuntime) {
//!     let _ = runtime.subject_soul_self_governance_capability_digest();
//! }
//! ```
//!
//! ```compile_fail
//! use bm_sdk::export_memory_space;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::import_memory_space;
//! fn main() {}
//! ```
//!
//! Governed recall raw core reports and owner revisions are SDK-private.
//!
//! ```compile_fail
//! use bm_sdk::DynamicStateResolutionReport;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::GovernedOwnerRevisionRef;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::GovernedOwnerValidity;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::GovernedRecallEligibilityDecision;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::GovernedRecallEligibilityReport;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::GovernedUpdateLineageItem;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::MemoryUpdateLineageReport;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::PremiseEvaluationItem;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::PremiseEvaluationReport;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::apply_memory_space_migration;
//! fn main() {}
//! ```

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;
#[cfg(all(
    feature = "nonproduction-replay-harness",
    any(
        feature = "profile-esp-standalone-memory",
        feature = "profile-esp-embedded-sdk",
        feature = "profile-linux-device-standalone-memory",
        feature = "profile-linux-device-embedded-sdk",
        feature = "profile-desktop-macos-standalone-memory",
        feature = "profile-desktop-macos-embedded-sdk",
        feature = "profile-desktop-linux-embedded-sdk",
        feature = "profile-desktop-windows-embedded-sdk",
        feature = "profile-server-linux-memory-gateway"
    )
))]
compile_error!("nonproduction-replay-harness cannot be combined with a production SDK profile");

#[cfg(all(feature = "target-esp", feature = "local-knowledge-sync"))]
compile_error!("local-knowledge-sync is not supported on target-esp profiles");

mod capability;
mod capability_snapshot;
mod governed_report;
mod host_environment;
mod learning;
mod learning_wake;
#[cfg(feature = "local-knowledge-sync")]
pub mod local_knowledge_sync;
mod local_time;
mod semantic_discovery;
pub use bm_core::memory::authorization::{
    LearningControls, ReadStamp, SubjectAuthorityRoot, SubjectRef,
};
pub use bm_core::memory::{
    derive_contextual_user_attribution, AdmittedMethodLearningInputV1, ExternalContentCategoryV1,
    ExternalContentCompletenessV1, HostEnvironmentSnapshot, MethodAdoptionEvidenceV1,
    MethodAdoptionStatusV1, MethodContentRefV1, MethodLearningInputV1,
    MethodLearningMaterialDispositionV1, MethodLearningMaterialPurposeV1,
    MethodLearningMaterialRejectionV1, MethodLearningMaterialSourceV1, MethodLearningMaterialV1,
    MethodTaskEvaluationV1, MethodTaskEvaluatorV1, MethodTaskOutcomeV1,
    PerceptionCapabilitySnapshot, PerceptionCapabilityState, PerceptionEpisodeSourceRef,
    PerceptionInputEnvelope, PerceptionModality, PerceptionRetentionCeiling, PerceptionScope,
    PerceptionSource, PerceptionSourceKey, PerceptionSourceKind, PerceptionSourceRef,
    PerceptionTime, PerceptionUnavailableReason, TranscriptExternalContentManifestV1,
    TranscriptExternalContentUseV1, UserLocalTimeContext, VisualAttributionDecision,
    VisualAttributionInput, VisualCaptureContext, VisualCaptureForm, VisualDeviceUse, VisualFrame,
    VisualFrameStream, VisualImage, VisualInput, VisualMediaUnit, VisualObservation,
    VisualSceneAttributionEvidence, VisualVideo, VisualView,
};
pub use host_environment::{HostEnvironmentProvider, UnavailableHostEnvironmentProvider};
#[cfg(feature = "local-knowledge-sync")]
pub use local_knowledge_sync::{
    sync_local_knowledge_directory, LocalKnowledgeSyncConfig, LocalKnowledgeSyncReport,
};
pub use local_time::{
    SystemUserLocalTimeProvider, UnavailableUserLocalTimeProvider, UserLocalTimeProvider,
};
#[cfg(not(feature = "target-esp"))]
mod archive_thick_closure;
#[cfg(not(feature = "target-esp"))]
use archive_thick_closure::{
    push_projected_json, rebuild_projected_facet_closure, rebuild_projected_graph_closure,
    thick_snapshot_doc_requires_private_export,
};
mod mutation_capability;
#[cfg_attr(feature = "target-esp", path = "perception_esp.rs")]
mod perception;
pub use perception::{
    HostSentVisualPart, HostVisualDeliveryReceipt, PerceptionHostHandle,
    ProviderVisualDeliveryPacket, ProviderVisualPart, ProviderVisualWireRole,
    UserVisualAttachmentBinding, VisualDeliveryProof, VisualDeliveryProofLevel,
    VisualInferenceAuthorization, VisualSourceAuthorization, VisualSourceRevocation,
    VisualSubmissionReport, VisualToolRegistrySnapshot, VisualTurnPosition,
};
mod erasure;
mod instance_mount;
mod ops;
#[cfg(feature = "nonproduction-replay-harness")]
mod p8_semantic_off_run;
#[path = "runtime/perception_memory_types.rs"]
mod perception_memory_types;
#[cfg_attr(feature = "target-esp", path = "runtime_esp.rs")]
mod runtime;
mod runtime_facade_types;
pub use erasure::*;
pub use runtime::perception_memory::{
    BeetleVisualInferenceClient, BeetleVisualInferenceRequest, BeetleVisualInferenceResponse,
    VisualMemoryDeleteReport, VisualMemoryEntry, VisualMemoryObservationDecision,
};
mod conversation_lookup;
mod store;
pub use store::sharing::recall::SharedFactHit;
pub use store::sharing::{
    ShareAction, ShareController, ShareDraft, ShareFactDraft, ShareReceipt, ShareRecipient,
    ShareReview, ShareSource,
};
mod store_internal;
pub use conversation_lookup::ConversationIdResolution;

#[cfg(not(feature = "target-esp"))]
use ops::MemorySpaceScope;

pub use governed_report::*;
pub use mutation_capability::{
    MemoryMutationCapability, MemoryMutationCapabilityCatalog, MemoryMutationReliability,
    MemoryMutationSurface,
};
#[cfg(feature = "nonproduction-replay-harness")]
pub use p8_semantic_off_run::*;
#[allow(unused_imports)]
pub(crate) use store_internal::*;

#[cfg(not(feature = "target-esp"))]
use std::collections::{BTreeMap, BTreeSet};

#[cfg(not(feature = "target-esp"))]
use store_internal::StorePlatform;
use store_internal::StoreSnapshot;

pub use bm_core::agent::{ActiveWorkKind, ActiveWorkRecord, ForegroundWorkStatus};
#[cfg(feature = "nonproduction-replay-harness")]
pub use bm_core::budget::NonproductionRuntimeBudgetLimits;
pub use bm_core::budget::{
    AdapterRuntimeBudget, EmbeddedWriteHeadroom, FacetRecallRuntimeBudget, FilesystemHeadroom,
    GovernedStateRuntimeBudget, GraphExpansionRuntimeBudget, LlmGatewayBudget, MaintenanceBudget,
    MemoryCoreBudget, MutationOperationReceiptCapacityExhaustion, MutationOperationReceiptQuota,
    MutationOperationReceiptRetentionPolicy, ProjectionRenderBudget, ProjectionSourceBudget,
    ProviderModelContextLimit, RecallDeliveryRuntimeBudget, RuntimeBudgetReadmissionRequired,
    RuntimeBudgetReport, RuntimeJobBudget, RuntimeRetentionQuotaReport, StoreRuntimeBudget,
    StoreWorkingSetBudget, TranscriptGovernanceBudget, VisualPerceptionRuntimeBudget,
    VolatileMemoryHeadroom,
};
pub use bm_core::feature_gate::{ProfileId, RoleFeature, TargetFeature};
pub use bm_core::llm::{
    LlmClient, LlmHttpClient, LlmModelCompat, LlmResponse, Message, StopReason, ToolCall,
    ToolChoicePolicy, ToolSpec,
};
pub use bm_core::memory::SubjectExpressionDiscipline;
pub use bm_core::memory::{
    build_core_revision_diff_from_record, build_memory_graph_persistence_plan,
    build_relationship_boundary_audit_from_constitution_audit, build_soul_compact_digest,
    build_soul_feedback_report_from_turn_ledger,
    build_soul_growth_proposal_from_core_revision_record,
    build_soul_growth_proposals_from_core_revision_ledger, build_soul_kernel2_gate_report,
    build_soul_regression_suite_report, build_temporal_memory_graph_from_evidence,
    build_vault_migration_preflight, compile_edge_memory_budget_report,
    plan_memory_autopilot_for_profile, promote_task_experience_to_procedure,
    protocol_window_user_delta, rerank_recall_with_temporal_graph,
    rerank_recall_with_temporal_graph_and_facets, strip_assistant_reasoning_tags,
    CompactMemoryGraph, DroppedProjectionCandidate, EvidenceBacklink, FacetCoverageSelectionReport,
    FacetRankFusionCandidateReport, FacetRankFusionReport, GraphFacetPropagationContext,
    GraphRecallCandidateScore, GraphRecallExpansionBudget, GraphRecallExpansionBudgetReport,
    GraphRecallRerankReport, MemoryAutopilotInput, MemoryGraphBacklinkMembership,
    MemoryGraphDependencyRef, MemoryGraphEdge, MemoryGraphEdgeKind, MemoryGraphEdgeMembership,
    MemoryGraphEvidence, MemoryGraphInspectView, MemoryGraphListFilter, MemoryGraphListReport,
    MemoryGraphListRequest, MemoryGraphNode, MemoryGraphNodeKind, MemoryGraphNodeMembership,
    MemoryGraphOwnerBinding, MemoryGraphPageBacklink, MemoryGraphPageEdge, MemoryGraphPageNode,
    MemoryGraphPersistencePlan, MemoryGraphPublicSourceKind, MemoryGraphReadChainValidation,
    MemoryGraphReadState, MemoryGraphRecallIndexDoc, MemoryGraphRevisionDoc,
    MemoryGraphScopeManifest, PrivateDisclosureIntegrityGuard, PrivateMaterialRedactionReport,
    ProceduralMemoryPromotionInput, ProceduralMemoryPromotionPolicy,
    ProceduralMemoryPromotionReport, ProjectionBudgetDecision, ProjectionFaithfulnessCheck,
    ProjectionPrivacyDecision, QueryFacetInput, RelationshipBoundaryAudit, SkillEvolutionReport,
    SoulCompactDigest, SoulFeedbackReport, SoulGrowthDecision, SoulGrowthProposal,
    SoulKernel2GateReport, SoulRegressionSuite, SubjectProjectionBoundaryProtocolReport,
    SubjectProjectionMountReport, SubjectProjectionReport, SubjectProjectionWorkIntegrityReport,
    TemporalMemoryGraphBuildReport, TemporalMemoryGraphGateReport, TemporalValidity, VaultManifest,
    VaultMigrationPreflight, WorkbenchApiMap, WorkbenchSurface, MEMORY_GRAPH_SCHEMA_VERSION,
};
pub use bm_core::memory::{
    build_long_term_memory_extraction_input, inspect_archive_recall,
    inspect_continuity_capsule_recall, inspect_memory_hygiene, inspect_personality_governance,
    inspect_runtime_skill_recall, inspect_shared_factual_recall, inspect_task_recall,
    inspect_working_recall, load_prompt_memory_context, recall_long_term_memory_block,
    run_post_reply_memory_maintenance, search_archive_records_detailed,
    ArchivePromptSelectionReport, ArchiveSearchHit, ArchiveSearchQueryReport,
    AutonomyCadenceAvailability, AutonomyCadenceReadoutV1, AutonomyIdleDisposition,
    ContinuityCapsule, ContinuityCapsuleKind, ContinuityCapsuleMaintenanceOutcome,
    ContinuityCapsuleOperatorSummary, ContinuityCapsuleScopeKind, ContinuityCapsuleSource,
    ContinuityCapsuleStatus, ContinuityPulseKind, ContinuitySnapshotKindCount,
    ContinuitySnapshotManifest, CoreRevisionConflictClass, CoreRevisionCorrectionKind,
    CoreRevisionGovernanceDigest, CoreRevisionOutcome, CoreRevisionTimelineEntry,
    CrossPlanePlaneSignal, CrossPlaneRerankCandidate, CrossPlaneRerankResult, IngressKind,
    IntelligenceReplayAlert, IntelligenceReplayAlertCode, IntelligenceReplayInspection,
    IntelligenceReplayTurnDigest, LongTermMemoryConfidence, LongTermMemoryDraft,
    LongTermMemoryEntry, LongTermMemoryEvidenceState, LongTermMemoryFreshness, LongTermMemoryKind,
    LongTermMemoryProvenance, LongTermMemoryQuery, LongTermMemorySlot, LongTermMemorySourceScope,
    LongTermMemorySourceType, LongTermMemoryStaleHint, MemoryHygieneInspection, MemoryProfile,
    MemorySystemKind as MemoryRuntimeSystemKind, ParsedLongTermMemoryExtraction,
    PersonalityClosureReport, PersonalityGovernanceEvent, PersonalityGovernanceInspection,
    PersonalityGovernanceRepairAction, PersonalityGovernanceRepairPlan,
    PersonalityRelationshipApplicability, PersonalityRuntimeGovernanceGate,
    PostReplyMemoryMaintenanceContext, PostReplyMemoryMaintenanceInput,
    PostReplyMemoryMaintenanceOutcome, ProjectionSourceAuthority, PromptMemoryContext,
    PromptMemoryContextParams, PromptParticipationPlan, PromptProjectionSource,
    PromptProjectionSurfaceRole, PromptRecallIntent, RecallCandidate, RecallPlane, RecallQuery,
    RecallSelectionReport, RelationshipConstitutionAudit, SharedFactualPlaneObservation,
    SharedFactualPlaneSnapshot, SharedFactualReconcileAction, WorkingRecallInspection,
    AUTONOMY_CADENCE_READOUT_SCHEMA_VERSION,
};
pub use bm_core::memory::{
    compile_subject_soul_founding_core, default_agent_subject_id, default_memory_space_id,
    plan_relationship_source_control, plan_subject_soul_lifecycle_v1,
    plan_subject_soul_provision_v1, primary_human_subject_id,
    rebase_subject_soul_safe_history_plan_v1, rebase_subject_soul_source_review_plan_v1,
    render_subject_soul_constitutional_block, source_governance_ledger_view_v1,
    subject_soul_lifecycle_intent_digest_v1, subject_soul_provision_intent_digest_v1,
    system_governor_subject_id, validate_subject_soul_post_image,
    validate_subject_soul_review_boundaries_v1, ActorAttribution, AssistantMessageSettlement,
    CanonicalTurnDelta, CommittedSessionMessage, ConversationCatalogEntry, ConversationCatalogPage,
    ConversationCatalogPreview, ConversationKey, ConversationScope, DeferredGovernanceJobStatus,
    DeferredGovernanceJobSummary, DeferredGovernanceQueueReport, DerivedMemoryPlane,
    DerivedMemoryRef, GovernedWriteDecision, HostOpaqueRef, HostRefRelation, HostRefVisibility,
    HumanSoulLifecycleConfirmationV1, LongTermInvalidationContract, LongTermInvalidationReasonCode,
    MemoryCandidateContent, MemoryCandidateSemanticDecision, MemoryCandidateSemanticJudgment,
    MemoryCandidateTarget, MemoryEvidenceAuthority, MemoryGovernancePolicyMutation,
    MemoryGovernancePolicyRef, MemoryGovernanceSelector, MemoryGovernanceSuppressionDuration,
    MemoryLongTermControlDecision, MemoryLongTermControlView, MemoryLongTermGovernancePolicy,
    MemoryLongTermMutation, MemoryLongTermSelector, MemoryLongTermTarget,
    MemoryMutationBusinessResult, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryMutationReceipt, MemoryPlaneGovernanceReport,
    MemoryPrivacyClass, MemorySemanticJudgmentSource, MemorySubjectVisibilityPolicy,
    MemoryTurnDeliveryStatus, MemoryTurnProtocol, MemoryTurnSource, MemoryWriteAuthority,
    MemoryWriteCandidate, MemoryWriteDomain, PostTurnGovernanceAttemptAuthorityV3,
    PostTurnGovernanceBindingRevisionIndexV1, PostTurnGovernanceBindingRevisionRefV1,
    PostTurnGovernanceBindingSnapshotV1, PostTurnGovernanceDecisionDispositionV1,
    PostTurnGovernanceDecisionSummaryV1, PostTurnGovernanceErrorClassV2,
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceExecutionBlockAuthorityV1,
    PostTurnGovernanceExecutionBlockReasonV1, PostTurnGovernanceFailureCode,
    PostTurnGovernanceFailureStage, PostTurnGovernanceIdentityV2, PostTurnGovernanceJob,
    PostTurnGovernanceJobRefV2, PostTurnGovernanceJobStatusV2,
    PostTurnGovernanceMethodApplicationV1, PostTurnGovernancePrivacyAuthorityV1,
    PostTurnGovernanceProviderProtocolV1, PostTurnGovernanceReceiptV4,
    PostTurnGovernanceReconciliationCursorV1, PostTurnGovernanceScopeIndexV4,
    PostTurnPrivateGardenReport, PostTurnSemanticGovernanceReport, PrivateDocEntry,
    PrivateDocWorkspace, PrivateGardenAdmissionDecision, PrivateGardenGovernanceManifestAction,
    PrivateGardenGovernanceManifestEntry, RedactedTranscriptAssistantMessage,
    RedactedTranscriptSlice, RelationshipAccessConstraintV1, RelationshipConstraintLatticeV1,
    RelationshipDisclosureCeilingV1, RelationshipSourceAuthorityKindV1,
    RelationshipSourceClausesV1, RelationshipSourceConstitutionV1,
    RelationshipSourceControlActionV1, RelationshipSourceControlAuthorityV1,
    RelationshipSourceControlContractErrorV1, RelationshipSourceControlErrorKeyV1,
    RelationshipSourceControlIntentActionV1, RelationshipSourceControlIntentV1,
    RelationshipSourceControlOutcomeV1, RelationshipSourceControlPlanV1,
    RelationshipSourceControlReportV1, RelationshipSourceControlResultV1,
    RelationshipSourceExpectedStateV1, RelationshipSourceProvenanceV1,
    RelationshipSourceReadRequestV1, RelationshipSourceReadSelectorV1,
    RelationshipSourceScopeManifestV1, RelationshipSourceStateV1, SessionTurnCommitReport,
    SharedFactWriteGovernanceContext, SharedMemoryWriteOutcome, SoulCandidateDisposition,
    SoulCandidateHandoffReport, SubjectDescriptor, SubjectKind, SubjectLifecycleState,
    SubjectRegistry, SubjectRelationshipEdge, SubjectRelationshipGraph, SubjectRelationshipKind,
    SubjectScopedRuntime, SubjectSoulBinding, SubjectSoulConstitutionalViewV1,
    SubjectSoulContractError, SubjectSoulContractResult, SubjectSoulDeniedRevisionV1,
    SubjectSoulExpectedStateV1, SubjectSoulFoundingCharterSeedV1, SubjectSoulGenerationTombstoneV1,
    SubjectSoulLifecycleActionV1, SubjectSoulLifecycleAuthorityV1, SubjectSoulLifecycleErrorKey,
    SubjectSoulLifecycleMutationRequestV1, SubjectSoulLifecycleStateV1,
    SubjectSoulManifestOwnerRoleV1, SubjectSoulMutationOutcomeV1, SubjectSoulMutationReportV1,
    SubjectSoulOperatorSafeExportV1, SubjectSoulPendingSourceReviewV1,
    SubjectSoulProvisionIntentV1, SubjectSoulReadOutcomeV1, SubjectSoulReadRequestV1,
    SubjectSoulReadSelectorV1, SubjectSoulReadViewV1, SubjectSoulRelationshipProjectionV1,
    SubjectSoulRetainedMaterialV1, SubjectSoulRevisionEvidenceV1, SubjectSoulRevisionOriginV1,
    SubjectSoulRevisionProvenanceV1, SubjectSoulSourceAuthorityV1,
    SubjectSoulSourceReadAvailabilityV1, SubjectSoulSourceReviewBasisV1,
    SubjectSoulSourceReviewStateV1, SubjectSoulSurface, SubjectSoulTerminalActionV1,
    SubjectVisibility, ToolObservationDigest, TranscriptActivityBucket, TranscriptActivityReport,
    TranscriptAnchor, TranscriptAssistantMessage, TranscriptAssistantMessageRecord,
    TranscriptAttrEnvelope, TranscriptAttrGovernance, TranscriptAttrLink,
    TranscriptAttrRedactionPolicy, TranscriptAttrScope, TranscriptAttrSource,
    TranscriptAttrSourceKind, TranscriptAttrTarget, TranscriptAttrValueKind,
    TranscriptAttrWriteRejection, TranscriptAttrWriteReport, TranscriptCatalogLifecycle,
    TranscriptCommitReport, TranscriptConversationAlias, TranscriptEvidenceRef,
    TranscriptInputMessage, TranscriptLifecycleAggregate, TranscriptLifecycleState,
    TranscriptLifecycleStats, TranscriptLifecycleTransition, TranscriptLocator,
    TranscriptPerceptionItemUse, TranscriptPerceptionSourceUseV1, TranscriptQueryCursor,
    TranscriptRedactionReason, TranscriptRedactionReportItem, TranscriptRedactionState,
    TranscriptRepairIssue, TranscriptRepairIssueKind, TranscriptRepairReport,
    TranscriptReplayAudit, TranscriptReplayView, TranscriptSearchExcerpt, TranscriptSearchHit,
    TranscriptSearchLifecycle, TranscriptSearchPage, TranscriptSearchSort,
    TranscriptTimelineAnchor, TranscriptTimelinePage, TranscriptTurnPage, TranscriptTurnRecord,
    TranscriptUtcRange, VerifiedSubjectSoulReadViewV1, SUBJECT_SOUL_MAX_CLAUSES_PER_FIELD,
    SUBJECT_SOUL_MAX_CLAUSE_CHARS, SUBJECT_SOUL_MAX_TOTAL_CHARS, SUBJECT_SOUL_SCHEMA_VERSION,
};
pub use bm_core::memory::{
    governed_evidence_document_content_digest, governed_evidence_source_locator_digest,
    AdmittedAgentToolEvidenceV1, AgentSkillUsageFeedbackV1, AgentToolExperienceSelectionV1,
    AgentToolUsageFeedbackV3, EvidenceDocumentScope, ExternalGroundedSnippetV1, FacetReportView,
    ForgettingDecisionReport, GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft,
    GovernedEvidenceDocumentSourceKind, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    GovernedOwnerRevisionRef, GovernedOwnerTermination, GovernedOwnerTransition,
    GovernedRecallEligibility, GovernedRecallEligibilityReason, GovernedSourceLifecycleError,
    LongTermMemoryGovernedContent, LongTermMemoryHeadManifest,
    LongTermMemoryRetainedRevisionDigest, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionOrigin, LongTermMemoryVersionScopeManifest,
    MemoryLongTermAffectedFacetDoc, MemoryTurnProjectionReceiptV2, MemoryUpdateLineageFailure,
    PostTurnLearningEvidenceV3, PostTurnLearningInputV3, PremiseEvaluationDecision,
    PremiseTypedSource, ProceduralApplicabilityContextV1, ProceduralExecutionOutcomeV1,
    ProceduralFeedbackAuthorityV2, ProceduralFeedbackMethodDispositionV1,
    ProceduralFeedbackReceiptV2, ProceduralHumanConfirmationV1,
    ProceduralLearningReadAvailabilityV1, ProceduralLearningWorkV1,
    ProceduralMethodDispositionPhaseV1, ProceduralProducerClaimsV1, ProceduralProducerErrorV1,
    ProceduralProducerPrincipalV1, ProceduralProducerRevisionRefV1, ProceduralProducerScopeV1,
    ProceduralProducerSourceAuthorityV1, ProceduralProducerSpecV1, ProceduralProducerStateV1,
    ProceduralProducerToolV1, ProceduralProjectionBindingV1, ProceduralProjectionIdentityV1,
    ProceduralReconciliationBlockV1, ProceduralSourceSensitivity, RuntimeSkillSelectionV1,
    RuntimeSkillUsageFeedbackV1, StandardAgentSkillSelectionV1, TaskLearningSelectionV1,
    TaskLearningUsageFeedbackV1, ToolExecutionCountsV1, ToolExecutionFactV1, ToolExecutionOutcome,
    ToolMethodEvidenceV1, FORBIDDEN_PROJECTION_PRIVATE_MARKERS,
    GOVERNED_EVIDENCE_DOCUMENT_SCHEMA_VERSION, LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
    MAX_EXTERNAL_GROUNDED_SNIPPETS,
};
pub use bm_core::memory::{
    AppendTurnItemsIntent, BeginTurnIntent, ConversationLifecycleState, ConversationMeta,
    CreateConversationIntent, FinishTurnIntent, PayloadRef, ReadTranscriptBlobQuery,
    StaleOpenTurnPolicy, TextBodyRef, ToolResultOutcome, TranscriptAttachmentKind,
    TranscriptAttachmentRef, TranscriptAttachmentStorage, TranscriptBlobContent,
    TranscriptBlobSlot, TranscriptItemCursor, TranscriptItemInput, TranscriptItemPage,
    TranscriptItemPayload, TranscriptItemRecord, TranscriptLifecycleGranularity,
    TranscriptTurnHeader, TranscriptTurnView, TurnExecutionObservation,
    TurnExecutionObservationQuery, TurnExecutionObservationView, TurnPhase, TurnTerminalStatus,
    UpdateConversationMetaIntent, WorkMilestonePhase,
};
pub use bm_core::memory::{
    ConversationCompactionModel, MemoryConversationCompactionReport,
    MemoryConversationCompactionRequest, TranscriptCompactionCheckpoint,
};
pub use bm_core::metrics::{
    RuntimeMetricCounters, RuntimeMetricEvidenceSummary, RuntimeMetricsQuery, RuntimeMetricsReport,
    RuntimeMetricsSource, RUNTIME_METRICS_SCHEMA_VERSION,
};
pub use bm_core::orchestrator::PressureLevel;
pub use bm_core::platform::build_memory_operator_surface as build_operator_surface;
pub use bm_core::platform::{
    render_memory_operator_surface_text, MemoryOperatorDiffView, MemoryOperatorForgeView,
    MemoryOperatorInspectView, MemoryOperatorInspectionTarget, MemoryOperatorPolicyView,
    MemoryOperatorProgramMemoryView, MemoryOperatorRecallTrace, MemoryOperatorRelationshipTarget,
    MemoryOperatorRepairView, MemoryOperatorSoulGovernanceView, MemoryOperatorSurfaceSummary,
    MemoryOperatorTraceView, ResponseBody,
};
pub use bm_core::resource::{
    RuntimeResourceObservation, RuntimeResourceProbe, RuntimeResourceProbeSource,
    RuntimeResourceSnapshot, RuntimeResourceUnavailableReason,
};
pub use bm_core::runtime::{
    RuntimeForegroundSource, RuntimeLifecycleAdmission, RuntimeLifecycleDiagnosisReport,
    RuntimeLifecycleDisposition, RuntimeLifecycleModeInput, RuntimeLifecycleOperation,
    RuntimeLifecycleReport, RuntimeLifecycleTrigger, RuntimeModeSnapshot, RuntimeObservation,
    SoulKernelLayerStatus, SoulKernelRecoveryAction, SoulKernelRecoveryReport,
    SoulKernelRuntimeBundleStatus, SoulKernelStatus,
};
pub use bm_core::skills::{
    canonical_runtime_skill_owner_id, fingerprint_agent_tool_registry, AgentSkillAccess,
    AgentSkillDirConfig, AgentSkillDirectoryReport, AgentSkillDirectoryWarning,
    AgentSkillMountReport, AgentSkillPackageRecord, AgentSkillPackageStatus,
    AgentSkillPackageWarning, AgentSkillProjectionAudit, AgentSkillProjectionRejection,
    AgentSkillProjectionSource, AgentSkillRecallHit, AgentSkillRefreshPolicy,
    AgentSkillRegistrySnapshot, AgentSkillResourceSummary, AgentSkillScope, AgentSkillTrust,
    AgentToolDescriptor, AgentToolExperienceConfidence, AgentToolExperienceOwnerLocatorV3,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceRecord, AgentToolExperienceStatus,
    AgentToolExperienceStatusReport, AgentToolHint, AgentToolOutcome, AgentToolProjectionAudit,
    AgentToolProjectionRejection, AgentToolRegistryOwner, AgentToolRegistryRef,
    AgentToolRegistryReport, AgentToolRegistryScope, AgentToolRegistrySnapshot,
    AgentToolSelectionReport, CapabilityAtomImportOutcome, CapabilityAtomSyncOutcome,
    ProjectedAgentSkillHint, RuntimeSkillApplicability, RuntimeSkillApplicabilityContext,
    RuntimeSkillApplicabilityTarget, RuntimeSkillCapabilityAffinity, RuntimeSkillConstraint,
    RuntimeSkillConstraintKind, RuntimeSkillCreationRef, RuntimeSkillDeliveryDropReason,
    RuntimeSkillEvidenceBinding, RuntimeSkillEvidenceKind, RuntimeSkillFailureMode,
    RuntimeSkillFeedbackKind, RuntimeSkillGovernanceOutcome, RuntimeSkillIntrinsicContract,
    RuntimeSkillOrigin, RuntimeSkillOwnerLocator, RuntimeSkillOwningScope, RuntimeSkillPremise,
    RuntimeSkillPremiseObservation, RuntimeSkillPremiseRequirement, RuntimeSkillProjectionPolicy,
    RuntimeSkillReuseOutcome, RuntimeSkillSafeEvidenceRef, RuntimeSkillTrigger,
    RuntimeSkillTriggerKind, RuntimeSkillVersionConstraint, RuntimeSkillWrite,
    RuntimeSkillWriteOutcome, RuntimeSkillWriteSource, AGENT_TOOL_NO_EXPERIENCE_REASON,
    AGENT_TOOL_REGISTRY_FINGERPRINT_MISMATCH, AGENT_TOOL_REGISTRY_FORBIDDEN_BY_PROFILE,
    RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
};
pub use bm_core::task::{TaskItem, TaskPriority, TaskQuery, TaskStatus};
pub use bm_core::task_execution::{TaskArtifactRecord, TaskRunRecord};
pub use bm_core::IdleMemoryForgeAdjudicationState;
pub use bm_core::{CapabilityUnavailableReason, Error, ErrorClass, Result};
pub use capability::{
    resolve_memory_capabilities, AdapterTransportVisibility, GovernedStateMemoryCapability,
    MemoryAdapterCapabilityCatalog, MemoryAdapterCapabilityPolicy, MemoryCapabilityCatalog,
    MemoryCapabilityPolicy, MemoryEntryRuntimeCapabilityCatalog, MemoryIndexedRecallVisibility,
    MemoryOperationVisibility, MemoryPrivacyPolicy, MemoryRuntimeLifecycleCapability,
    MemoryValidationCapability, ProceduralLearningCapability, RuntimeSkillRecallTransport,
};
pub use capability_snapshot::{
    platform_capability_snapshot, platform_capability_snapshot_file_name,
    platform_profile_feature_id, PlatformAdapterSnapshot, PlatformAdapterTransportSnapshot,
    PlatformCapabilitySnapshot, PlatformCompiledFeatureSnapshot, PlatformEntryRuntimeSnapshot,
    PlatformGovernedOperationSnapshot, PlatformGovernedStateSnapshot,
    PlatformIndexedRecallSnapshot, PlatformLifecycleSnapshot, PlatformMemoryOperationSnapshot,
    PlatformProceduralLearningSnapshot, PlatformValidationSnapshot,
    PLATFORM_CAPABILITY_SNAPSHOT_SCHEMA,
};
pub use learning::{
    AuthorizedGovernanceEnvelope, CooperativeYieldReason, GovernanceCommitAuthority,
    GovernanceEgressAuthority, GovernanceExecutionOperation, GovernanceExecutionPort,
    GovernanceExecutionPortFailure, ImmutableGovernanceExecutionBinding,
    MemoryLearningAttachmentIdentity, MemoryLearningAttachmentStatusAuthority,
    MemoryLearningCycleOutcome, MemoryLearningCycleReport, MemoryLearningCycleRequest,
    MemoryLearningEngine, MemoryLearningServiceControlAuthorities,
    MemoryLearningServiceControlAuthority, MemoryLearningServiceControlOperation,
    MemoryLearningServiceStatusAuthority, MemoryLearningStateReport, MemoryLearningWake,
    MemoryLearningWakeSink, MemoryLearningYieldReport, MemoryMethodTrialCandidate,
    MemoryMethodTrialReport, MemoryMethodTrialRequest, MemoryProceduralLearningRunReport,
    MemoryProceduralLearningStateReport, MemoryProceduralProducerControlReport,
    MemoryProceduralProducerControlRequest, MemoryProceduralProducerReadReport,
    MemoryProceduralReconciliationRecoveryTarget, MemoryProceduralReconciliationResumeReport,
    MemoryProceduralReconciliationResumeRequest, MemoryProceduralReconciliationRunReport,
    MemoryProceduralReconciliationStatusReport, MemoryProceduralReconciliationStatusRequest,
    MemoryProceduralSubmissionCapability,
};
#[cfg(feature = "nonproduction-replay-harness")]
pub use ops::GovernedRuntimeSkillWriteInput;
pub use ops::{
    GovernedScopeArchiveEntry, GovernedScopeArchiveRootV2, MemoryArchiveScope,
    MemoryBriefProjectionRequest, MemoryCloseReport, MemoryCloseRequest, MemoryConsolidationReport,
    MemoryConsolidationState, MemoryConversationListReport, MemoryConversationListRequest,
    MemoryEvalEvidenceApplicability, MemoryEvalQuestionEvaluation, MemoryEvalRecallAblationReport,
    MemoryEvalRecallAblationSlice, MemoryEvalRecallAtK, MemoryEvalRecallBenchmarkContext,
    MemoryEvalRecallCandidate, MemoryEvalRecallCandidateEvidenceBinding,
    MemoryEvalRecallCandidateRenderLoss, MemoryEvalRecallCandidateSelectionLoss,
    MemoryEvalRecallEvidenceGroupCoverage, MemoryEvalRecallEvidenceRefIndexEntry,
    MemoryEvalRecallFacetStageDiagnostics, MemoryEvalRecallGoldRank,
    MemoryEvalRecallGraphDistanceToGold, MemoryEvalRecallLossEntry, MemoryEvalRecallLossLedger,
    MemoryEvalRecallMetrics, MemoryEvalRecallPrivacyReport, MemoryEvalRecallReport,
    MemoryEvalRecallRequest, MemoryEvalRecallStageCandidateMatch, MemoryEvalRecallStageDiagnostics,
    MemoryEvalRecallStageEvidenceRefs, MemoryEvidenceDependentReconcileReport,
    MemoryEvidenceDependentReconcileRequest, MemoryEvidenceDocumentListReport,
    MemoryEvidenceDocumentListRequest, MemoryEvidenceDocumentMutation,
    MemoryEvidenceDocumentReadReport, MemoryEvidenceDocumentReadRequest,
    MemoryEvidenceDocumentSummary, MemoryEvidenceDocumentView, MemoryEvidenceDocumentWriteSummary,
    MemoryEvidenceRefView, MemoryEvidenceRefVisibility, MemoryFacetRecallIndexReport,
    MemoryGovernanceBindingInstallReport, MemoryGovernanceBindingInstallRequest,
    MemoryGovernanceCredentialChangedReport, MemoryGovernanceCredentialChangedRequest,
    MemoryGovernanceJobRunReport, MemoryGovernanceJobStatusReport,
    MemoryGovernanceJobStatusRequest, MemoryGovernancePolicyMutationReport,
    MemoryGovernanceProviderPermissionChangedReport,
    MemoryGovernanceProviderPermissionChangedRequest, MemoryGraphIntegrityMaintenanceReport,
    MemoryGraphIntegrityMaintenanceRequest, MemoryGraphRecallIndexReport,
    MemoryIdleSelfRuntimeReport, MemoryIdleSelfRuntimeRequest, MemoryInspectionReport,
    MemoryInspectionRequest, MemoryLogicalEvidenceDocumentReplaceReport,
    MemoryLogicalEvidenceDocumentReplaceRequest, MemoryLongTermDetailReport,
    MemoryLongTermDetailRequest, MemoryLongTermListReport, MemoryLongTermListRequest,
    MemoryLongTermMutationReport, MemoryLongTermMutationRequest, MemoryLongTermPolicyDetailReport,
    MemoryLongTermPolicyDetailRequest, MemoryLongTermPolicyListReport,
    MemoryLongTermPolicyListRequest, MemoryLongTermPolicyRequest, MemoryLongTermPolicyView,
    MemoryMaintenanceReport, MemoryMaintenanceRequest, MemoryMutationExecution,
    MemoryProceduralLearningIntentReport, MemoryProjectionAuditReport,
    MemoryProjectionGatewayAuditView, MemoryProjectionOptions, MemoryProjectionOutput,
    MemoryProjectionPrivateGateAudit, MemoryProjectionReport, MemoryProjectionRequest,
    MemoryProjectionSafeAuditReport, MemoryProjectionSectionAudit, MemoryProjectionSourceAudit,
    MemoryRecallDeliveryReport, MemoryRecallDeliverySafeView, MemoryRecallRenderDecision,
    MemoryRecallRenderDropReason, MemoryRecallReport, MemoryRecallRequest,
    MemoryRecallSelectionDecision, MemoryRecallSelectionDropReason, MemoryRecallTemporalOperation,
    MemoryRecoverReport, MemoryRecoverRequest, MemoryRenderedEvidenceCapsule, MemoryReplayReport,
    MemoryReplayRequest, MemoryRetentionCompactionReport, MemoryRetentionCompactionRequest,
    MemorySpaceArchive, MemorySpaceExportReport, MemorySpaceExportRequest,
    MemorySpaceImportConflict, MemorySpaceImportReport, MemorySpaceImportRequest,
    MemorySpacePrivateMaterialPolicy, MemorySpaceProjectionScope, MemoryTranscriptActivityReport,
    MemoryTranscriptActivityRequest, MemoryTranscriptAttrWriteReport,
    MemoryTranscriptAttrWriteRequest, MemoryTranscriptCommitReport, MemoryTranscriptCommitRequest,
    MemoryTranscriptExportReport, MemoryTranscriptExportRequest, MemoryTranscriptLifecycleReport,
    MemoryTranscriptLifecycleRequest, MemoryTranscriptRepairReport, MemoryTranscriptRepairRequest,
    MemoryTranscriptReplayReport, MemoryTranscriptReplayRequest, MemoryTranscriptSearchReport,
    MemoryTranscriptSearchRequest, MemoryTranscriptSearchScope, MemoryTranscriptTimelineReport,
    MemoryTranscriptTimelineRequest, MemoryTurnBatchFinalizeItem, MemoryTurnBatchFinalizeReport,
    MemoryTurnBatchFinalizeRequest, MemoryTurnFinalizeReport, MemoryTurnFinalizeRequest,
    MemoryWriteReport, MemoryWriteRequest, MemoryWriteTransactionReport,
    PrivateDisclosureIntegrityReport, PrivateDisclosureSurfaceReport, ProceduralLearningErrorKeyV1,
    ProceduralLearningSdkError, ProceduralLearningSdkErrorDisposition,
    ProceduralLearningSdkOperation, ProceduralLearningSdkResult, ProceduralMemoryDeliveryView,
    ProviderProjectionPayload, RelationshipSourceReadReportV1, RelationshipSourceSdkError,
    RelationshipSourceSdkOperation, RelationshipSourceSdkResult, RuntimeDisclosureProtocolReport,
    RuntimeOperatorAction, RuntimeOperatorActionReport, RuntimeSkillDetailReport,
    RuntimeSkillDetailRequest, RuntimeSkillEditRequest, RuntimeSkillListReport,
    RuntimeSkillListRequest, RuntimeSkillMutationReport, RuntimeSkillRetireRequest,
    RuntimeSkillSetEnabledRequest, RuntimeSkillSummary, SoulGovernanceSdkErrorDisposition,
    SoulLifeProjectionReport, SubjectSoulGovernedDisclosureDispositionV1,
    SubjectSoulGovernedDisclosureReportV1, SubjectSoulGovernedDisclosureRequestV1,
    SubjectSoulSdkError, SubjectSoulSdkOperation, SubjectSoulSdkResult,
    TemporalMemoryGraphMutationReport, TemporalMemoryGraphNodeOwnerRef,
    TemporalMemoryGraphWriteRequest, WorkIntegrityReport,
    GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION, MEMORY_PROJECTION_DELIVERY_DIGEST_SCHEMA_VERSION,
    MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
};
pub use ops::{
    V32AppendTurnItemsReport, V32BeginTurnReport, V32DeleteRawReport, V32DurableMutationExecution,
    V32FinishTurnReport, V32TransitionLifecycleReport,
};

#[cfg(feature = "nonproduction-replay-harness")]
pub use ops::{
    MemoryGovernanceActiveJobsReport, MemoryGovernanceActiveJobsRequest,
    MemoryGovernanceAttemptAuthorityReport, MemoryGovernanceAttemptAuthorityRequest,
    MemoryGovernanceBlockKind, MemoryGovernanceClaimedJobBlockReport,
    MemoryGovernanceClaimedJobBlockRequest, MemoryGovernanceClaimedJobYieldReport,
    MemoryGovernanceClaimedJobYieldRequest, MemoryGovernanceJobBlockReport,
    MemoryGovernanceJobBlockRequest, MemoryGovernanceJobClaimReport,
    MemoryGovernanceJobClaimRequest, MemoryGovernanceJobFailReport, MemoryGovernanceJobFailRequest,
    MemoryGovernanceJobRenewReport, MemoryGovernanceJobRenewRequest,
    MemoryGovernanceJobResumeReport, MemoryGovernanceJobResumeRequest,
    MemoryGovernanceJobRetryReport, MemoryGovernanceJobRetryRequest, MemoryGovernanceJobRunRequest,
    MemoryGovernanceReconcileReport, MemoryGovernanceReconcileRequest,
};

#[cfg(not(feature = "nonproduction-replay-harness"))]
#[allow(unused_imports)]
pub(crate) use ops::{
    MemoryGovernanceActiveJobsReport, MemoryGovernanceActiveJobsRequest,
    MemoryGovernanceAttemptAuthorityReport, MemoryGovernanceAttemptAuthorityRequest,
    MemoryGovernanceBlockKind, MemoryGovernanceClaimedJobBlockReport,
    MemoryGovernanceClaimedJobBlockRequest, MemoryGovernanceClaimedJobYieldReport,
    MemoryGovernanceClaimedJobYieldRequest, MemoryGovernanceJobBlockReport,
    MemoryGovernanceJobBlockRequest, MemoryGovernanceJobClaimReport,
    MemoryGovernanceJobClaimRequest, MemoryGovernanceJobFailReport, MemoryGovernanceJobFailRequest,
    MemoryGovernanceJobRenewReport, MemoryGovernanceJobRenewRequest,
    MemoryGovernanceJobResumeReport, MemoryGovernanceJobResumeRequest,
    MemoryGovernanceJobRetryReport, MemoryGovernanceJobRetryRequest, MemoryGovernanceJobRunRequest,
    MemoryGovernanceReconcileReport, MemoryGovernanceReconcileRequest,
};
#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
pub use runtime::MemorySpaceArchiveStreamReport;
#[cfg(all(feature = "deferred-source-proof", not(feature = "target-esp")))]
pub use runtime::{DeferredDestination, DeferredEffect, DeferredSourceProof};
pub use runtime::{
    MemoryAuditEvent, MemoryAuditSink, MemoryClock, MemoryIdentity, MemoryRuntime,
    MemoryRuntimeBuilder, MemoryRuntimeConfig, MemoryScope, NoopMemoryAuditSink,
    RuntimeBudgetLease, SystemMemoryClock,
};
#[cfg(not(feature = "target-esp"))]
pub use runtime::{
    SubjectAttentionOpportunity, SubjectCognition, SubjectCognitionBoundary, SubjectCognitionScope,
    SubjectCognitionStep, SubjectCognitionTurn, SubjectToolGuard, SubjectToolResult,
    SubjectToolResultKind, VerifiedSubjectEvidence,
};
#[cfg(feature = "nonproduction-replay-harness")]
pub use store::NonproductionStorePreparation;
pub use store::{
    profile_memory_system_kind, DefaultVfsStorageIo, EmbeddedFileWriteCost, EmbeddedStorageIo,
    MemoryStoreHandle, SqliteOpenObservation, SqliteRepairOutcome, SqliteVerificationFinding,
    SqliteVerificationReport, StoreBackendConfig, StoreBackendKind, StoreCapacityBudget,
    StoreMountMode, StoreOpenReport, StorePathBudget, StoreRepairReport,
};
pub use store_internal::mutation::{
    InMemoryMutationCapacity, SqliteMutationCapacity, StoreMutationBudgetReport,
};
#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
pub use store_internal::SqliteCompactionReport;

#[cfg(feature = "nonproduction-replay-harness")]
pub mod nonproduction_replay_harness {
    pub fn soul_layer_address(
        owner: &bm_core::memory::SubjectSoulOwnerV1,
        namespace: &str,
        logical: &str,
    ) -> crate::Result<String> {
        crate::store_internal::schema::soul_layer::key(owner, namespace, logical)
    }

    pub fn export_memory_space(
        handle: &crate::MemoryStoreHandle,
        request: crate::MemorySpaceExportRequest,
    ) -> crate::Result<crate::MemorySpaceExportReport> {
        crate::export_memory_space_from_platform_with_budget(handle.platform(), request, None)
    }

    pub fn export_memory_space_with_visual_media(
        handle: &crate::MemoryStoreHandle,
        request: crate::MemorySpaceExportRequest,
    ) -> crate::Result<crate::MemorySpaceExportReport> {
        crate::export_memory_space_with_visual_media_from_platform_with_budget(
            handle.platform(),
            request,
            None,
        )
    }

    pub fn import_memory_space(
        handle: &crate::MemoryStoreHandle,
        request: crate::MemorySpaceImportRequest,
    ) -> crate::Result<crate::MemorySpaceImportReport> {
        crate::import_memory_space_from_platform_with_budget(handle.platform(), request, None)
    }

    pub use crate::store::ReplayStoreHarness;
    pub use crate::store_internal::schema::{
        GovernedEvidenceOwnerClaimBinding, GovernedEvidenceSourceClaimManifest,
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
    };
    #[cfg(not(target_os = "espidf"))]
    pub use crate::store_internal::InMemoryStoreEngine;
    #[cfg(feature = "sqlite-store")]
    pub use crate::store_internal::SqliteStoreEngine;
    pub use crate::store_internal::{
        AgentToolExperienceStoreLimitsV1, AgentToolExperienceStoreMutationOutcomeV1,
        AgentToolExperienceStoreMutationPlanV1, EmbeddedStoreEngine, MemoryStoreEvent,
        MemoryStoreEventKind, StoreBackendConfig, StoreBackendKind, StoreBlobAddress,
        StoreCapacityBudget, StoreConsistentBlobRead, StoreConsistentJsonRead,
        StoreConsistentReadRequest, StoreConsistentReadResult, StoreEngine, StoreEngineMutation,
        StoreEventLog, StoreEventScope, StoreJsonAddress, StoreJsonPrecondition, StoreMountMode,
        StoreMutation, StoreMutationBatch, StoreMutationBatchReport, StoreMutationBudgetReport,
        StoreOpenReport, StorePathBudget, StorePhysicalOwningScope, StorePlatform,
        StoreRepairReport, StoreSchemaManifest, StoreScopedProjectionReplaceReport,
        StoreScopedProjectionReplaceRequest, StoreScopedProjectionScope, StoreSnapshot,
        StoreSnapshotBlob, StoreSnapshotExportReport, StoreSnapshotImportReport,
        StoreSnapshotJsonDoc, StoreSnapshotReplaceReport, StoreTransactionReport,
        StoreTransactionRequest, V32AppendTurnItemsReport, V32BeginTurnReport, V32DeleteRawReport,
        V32FinishTurnReport, V32TransitionLifecycleReport, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
    };
    pub const CONVERSATION_META_NAMESPACE: &str =
        crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE;
    pub const CONVERSATION_TRANSCRIPT_TURN_NAMESPACE: &str =
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
    pub const CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE: &str =
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE;
    pub const CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE: &str =
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE;
    pub const GATEWAY_RESPONSE_TURN_MAP_NAMESPACE: &str =
        crate::store_internal::unified_transcript::GATEWAY_RESPONSE_TURN_MAP_NAMESPACE;
    pub const LONG_TERM_HEAD_MANIFEST_NAMESPACE: &str =
        crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE;
    pub const LONG_TERM_VERSION_MATERIAL_NAMESPACE: &str =
        crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
    pub const LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE: &str =
        crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE;
    pub const AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE: &str =
        crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE;
    pub const AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE: &str =
        crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE;
    pub const AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE: &str =
        crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE;
    pub const RUNTIME_SKILL_RECORD_NAMESPACE: &str =
        crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE;
    pub const RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE: &str =
        crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE;
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn export_memory_space_from_platform_with_budget(
    platform: &StorePlatform,
    request: MemorySpaceExportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<MemorySpaceExportReport> {
    export_memory_space_from_platform_impl(platform, request, runtime_budget, false)
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn export_memory_space_with_visual_media_from_platform_with_budget(
    platform: &StorePlatform,
    request: MemorySpaceExportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<MemorySpaceExportReport> {
    require_visual_archive_scope(&request)?;
    export_memory_space_from_platform_impl(platform, request, runtime_budget, true)
}

#[cfg(not(feature = "target-esp"))]
fn require_visual_archive_scope(request: &MemorySpaceExportRequest) -> Result<()> {
    if request.private_material_policy != MemorySpacePrivateMaterialPolicy::IncludePrivate
        || !matches!(request.scope, MemoryArchiveScope::Subject { .. })
    {
        return Err(Error::config(
            "memory_space_export",
            "explicit visual media export requires a private subject scope",
        ));
    }
    Ok(())
}

#[cfg(not(feature = "target-esp"))]
fn export_memory_space_from_platform_impl(
    platform: &StorePlatform,
    request: MemorySpaceExportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
    include_visual_media: bool,
) -> Result<MemorySpaceExportReport> {
    request.scope.validate()?;
    let scope = request.scope;
    let private_material_policy = request.private_material_policy;
    let store_scope = store_scoped_projection_scope(&scope)?;
    let subject_scope = match &scope {
        MemoryArchiveScope::Subject {
            memory_space_id,
            mounted_subject_id,
        } => Some(MemorySpaceScope {
            memory_space_id: memory_space_id.clone(),
            mounted_subject_id: mounted_subject_id.clone(),
        }),
        MemoryArchiveScope::SharedProgram { .. } => None,
    };
    let (mut snapshot, projection_report) = platform.export_memory_space_projection_impl(
        &store_scope,
        runtime_budget,
        include_visual_media,
        private_material_policy.includes_private(),
    )?;
    let (mut privacy_redactions, _) = if let Some(subject_scope) = &subject_scope {
        project_subject_archive(
            &mut snapshot,
            subject_scope,
            private_material_policy.includes_private(),
            include_visual_media,
            projection_report.operation_capacity,
            projection_report.max_retained_long_term_revisions_per_owner,
        )?
    } else {
        (
            project_shared_program_snapshot(&mut snapshot, &store_scope, private_material_policy)?,
            ArchiveEventDisclosure::default(),
        )
    };
    if !private_material_policy.includes_private() {
        privacy_redactions =
            privacy_redactions.saturating_add(projection_report.omitted_private_entries);
    }
    let root = governed_scope_archive_root_from_snapshot(
        &snapshot,
        scope.clone(),
        private_material_policy,
    )?;
    Ok(MemorySpaceExportReport {
        projection_scope: MemorySpaceProjectionScope {
            scope,
            private_material_policy,
        },
        archive: MemorySpaceArchive::from_snapshot(root, snapshot),
        privacy_redactions,
    })
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn import_memory_space_from_platform_with_budget(
    platform: &StorePlatform,
    request: MemorySpaceImportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<MemorySpaceImportReport> {
    request.scope.validate()?;
    let scope = request.scope;
    scope.validate_exact_identity(&request.archive.root().scope)?;
    validate_public_procedural_archive_boundary(request.archive.snapshot())?;
    if request.archive.root().private_material_policy != request.expected_private_material_policy {
        return Err(Error::config(
            "memory_space_import",
            "archive private material policy does not match the expected policy",
        ));
    }
    let recomputed_root = governed_scope_archive_root_from_snapshot(
        request.archive.snapshot(),
        scope.clone(),
        request.expected_private_material_policy,
    )?;
    if recomputed_root != *request.archive.root() {
        return Err(Error::config(
            "memory_space_import",
            "archive root does not match its canonical payload closure",
        ));
    }
    let store_scope = store_scoped_projection_scope(&scope)?;
    ensure_archive_memory_space_identity_and_policy(
        request.archive.snapshot(),
        &scope,
        request.expected_private_material_policy,
    )?;
    let archive_root = request.archive.root().clone();
    let replace = platform.replace_memory_space_projection_with_report(
        &store_scope,
        request.archive.snapshot(),
        runtime_budget,
    )?;
    Ok(MemorySpaceImportReport {
        imported_scope: scope,
        archive_root,
        deleted_json_docs: replace.deleted_json,
        inserted_json_docs: replace.inserted_json,
        deleted_events: replace.deleted_events,
        inserted_events: replace.inserted_events,
    })
}

const MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_ID: &str = "beetle-memory.memory-space-archive.v1";
const MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_VERSION: u32 = 1;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VerifiedMemorySpaceArchiveEnvelopeV1<R, S> {
    envelope_schema_id: String,
    envelope_schema_version: u32,
    root: R,
    snapshot: S,
}

#[cfg(not(feature = "target-esp"))]
#[inline(never)]
fn verify_memory_space_archive_closure(
    root: &GovernedScopeArchiveRootV2,
    snapshot: &StoreSnapshot,
) -> Result<()> {
    if root.schema_version != GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION
        || root.store_schema_id != store_internal::STORE_SCHEMA_ID
        || root.store_schema_version != store_internal::STORE_SCHEMA_VERSION
        || snapshot.schema_id != store_internal::STORE_SCHEMA_ID
        || snapshot.schema_manifest.schema_id != store_internal::STORE_SCHEMA_ID
        || snapshot.schema_manifest.schema_version != store_internal::STORE_SCHEMA_VERSION
    {
        return Err(Error::config(
            "memory_space_archive_codec",
            "archive schema identity or version does not match current clean-break contract",
        ));
    }
    root.scope.validate()?;
    validate_public_procedural_archive_boundary(snapshot)?;
    ensure_archive_memory_space_identity_and_policy(
        snapshot,
        &root.scope,
        root.private_material_policy,
    )?;
    let recomputed_root = governed_scope_archive_root_from_snapshot(
        snapshot,
        root.scope.clone(),
        root.private_material_policy,
    )?;
    if &recomputed_root != root {
        return Err(Error::config(
            "memory_space_archive_codec",
            "archive root does not match its canonical payload closure",
        ));
    }
    Ok(())
}

#[cfg(feature = "target-esp")]
#[inline(never)]
fn verify_memory_space_archive_closure(
    root: &GovernedScopeArchiveRootV2,
    snapshot: &StoreSnapshot,
) -> Result<()> {
    if root.schema_version != GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION
        || root.store_schema_id != store_internal::STORE_SCHEMA_ID
        || root.store_schema_version != store_internal::STORE_SCHEMA_VERSION
        || snapshot.schema_id != store_internal::STORE_SCHEMA_ID
        || snapshot.schema_manifest.schema_id != store_internal::STORE_SCHEMA_ID
        || snapshot.schema_manifest.schema_version != store_internal::STORE_SCHEMA_VERSION
    {
        return Err(Error::config_code(
            "memory_space_archive_codec",
            "archive_schema_mismatch",
        ));
    }
    root.scope.validate()?;
    let mut entries = Vec::with_capacity(
        snapshot
            .json_docs
            .len()
            .saturating_add(snapshot.events.len())
            .saturating_add(snapshot.blobs.len()),
    );
    for document in &snapshot.json_docs {
        entries.push(GovernedScopeArchiveEntry::json(
            &document.namespace,
            &document.key,
            &document.value,
        )?);
    }
    for event in &snapshot.events {
        let val = bm_core::compact_runtime::json::to_value(event)
            .map_err(|e| Error::config("governed_scope_archive_root", e.to_string()))?;
        entries.push(GovernedScopeArchiveEntry::event(
            &event.plane,
            &event.event_id,
            &val,
        )?);
    }
    for blob in &snapshot.blobs {
        entries.push(GovernedScopeArchiveEntry::blob(
            &blob.namespace,
            &blob.key,
            &blob.value,
        )?);
    }
    let recomputed = GovernedScopeArchiveRootV2::build(
        root.scope.clone(),
        root.private_material_policy,
        entries,
    )?;
    if &recomputed != root {
        return Err(Error::config_code(
            "memory_space_archive_codec",
            "archive_root_digest_mismatch",
        ));
    }
    Ok(())
}

pub(crate) fn encode_verified_memory_space_archive(
    archive: &MemorySpaceArchive,
) -> Result<Vec<u8>> {
    let envelope = verified_archive_envelope(archive)?;
    bm_core::compact_runtime::json::to_vec(&envelope)
        .map_err(|error| Error::config("memory_space_archive_codec", error.to_string()))
}

fn verified_archive_envelope(
    archive: &MemorySpaceArchive,
) -> Result<VerifiedMemorySpaceArchiveEnvelopeV1<&GovernedScopeArchiveRootV2, &StoreSnapshot>> {
    verify_memory_space_archive_closure(archive.root(), archive.snapshot())?;
    Ok(VerifiedMemorySpaceArchiveEnvelopeV1 {
        envelope_schema_id: MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_ID.to_string(),
        envelope_schema_version: MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_VERSION,
        root: archive.root(),
        snapshot: archive.snapshot(),
    })
}

pub(crate) fn decode_verified_memory_space_archive(bytes: &[u8]) -> Result<MemorySpaceArchive> {
    let envelope: VerifiedMemorySpaceArchiveEnvelopeV1<GovernedScopeArchiveRootV2, StoreSnapshot> =
        bm_core::compact_runtime::json::from_slice(bytes)
            .map_err(|error| Error::config("memory_space_archive_codec", error.to_string()))?;
    admit_archive_envelope(envelope)
}

fn admit_archive_envelope(
    envelope: VerifiedMemorySpaceArchiveEnvelopeV1<GovernedScopeArchiveRootV2, StoreSnapshot>,
) -> Result<MemorySpaceArchive> {
    if envelope.envelope_schema_id != MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_ID
        || envelope.envelope_schema_version != MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_VERSION
    {
        return Err(Error::config(
            "memory_space_archive_codec",
            "unsupported memory space archive envelope schema",
        ));
    }
    verify_memory_space_archive_closure(&envelope.root, &envelope.snapshot)?;
    Ok(MemorySpaceArchive::from_snapshot(
        envelope.root,
        envelope.snapshot,
    ))
}

#[cfg(not(feature = "target-esp"))]
mod archive_projection_host;
#[cfg(not(feature = "target-esp"))]
use archive_projection_host::*;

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
//! use bm_sdk::storage;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::MemoryStorage;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::StorageBackend;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::WriteBatch;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::WritePrivilege;
//! fn main() {}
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
//!
//! Internal governance worker methods and uncontracted core helpers are not
//! part of the public SDK facade.
//!
//! ```compile_fail
//! # use bm_sdk::MemoryRuntime;
//! fn cannot_call_internal_governance_block() {
//!     let _ = MemoryRuntime::block_governance_job;
//! }
//! ```
//!
//! ```compile_fail
//! use bm_sdk::build_soul_compact_digest;
//! fn main() {}
//! ```
//!
//! ```compile_fail
//! use bm_sdk::load_prompt_memory_context;
//! fn main() {}
//! ```

#![deny(private_interfaces)]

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
    AdmittedMethodLearningInputV1, ExternalContentCategoryV1, ExternalContentCompletenessV1,
    HostEnvironmentSnapshot, MethodAdoptionEvidenceV1, MethodAdoptionStatusV1, MethodContentRefV1,
    MethodLearningInputV1, MethodLearningMaterialDispositionV1, MethodLearningMaterialPurposeV1,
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
pub(crate) mod storage;
pub use conversation_lookup::ConversationIdResolution;

pub use governed_report::*;
pub use mutation_capability::{
    MemoryMutationCapability, MemoryMutationCapabilityCatalog, MemoryMutationReliability,
    MemoryMutationSurface,
};

#[cfg(not(feature = "target-esp"))]
pub(crate) type StorePlatform = crate::runtime::scoped_adapters::ScopedStoragePlatform;
#[cfg(feature = "target-esp")]
pub(crate) type StorePlatform = crate::runtime::esp_compact::store::CompactEspStore;
pub(crate) use crate::storage::types::StoreSnapshot;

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
    build_temporal_memory_graph_from_evidence, protocol_window_user_delta,
    rerank_recall_with_temporal_graph, CompactMemoryGraph, DroppedProjectionCandidate,
    EvidenceBacklink, FacetCoverageSelectionReport, FacetRankFusionCandidateReport,
    FacetRankFusionReport, GraphFacetPropagationContext, GraphRecallCandidateScore,
    GraphRecallExpansionBudget, GraphRecallExpansionBudgetReport, GraphRecallRerankReport,
    MemoryGraphBacklinkMembership, MemoryGraphDependencyRef, MemoryGraphEdge, MemoryGraphEdgeKind,
    MemoryGraphEdgeMembership, MemoryGraphEvidence, MemoryGraphInspectView, MemoryGraphListFilter,
    MemoryGraphListReport, MemoryGraphListRequest, MemoryGraphNode, MemoryGraphNodeKind,
    MemoryGraphNodeMembership, MemoryGraphOwnerBinding, MemoryGraphPageBacklink,
    MemoryGraphPageEdge, MemoryGraphPageNode, MemoryGraphPersistencePlan,
    MemoryGraphPublicSourceKind, MemoryGraphReadChainValidation, MemoryGraphReadState,
    MemoryGraphRecallIndexDoc, MemoryGraphRevisionDoc, MemoryGraphScopeManifest,
    ProjectionBudgetDecision, ProjectionFaithfulnessCheck, ProjectionPrivacyDecision,
    QueryFacetInput, SubjectProjectionBoundaryProtocolReport, SubjectProjectionMountReport,
    SubjectProjectionReport, SubjectProjectionWorkIntegrityReport, TemporalMemoryGraphBuildReport,
    TemporalMemoryGraphGateReport, TemporalValidity, WorkbenchApiMap, WorkbenchSurface,
    MEMORY_GRAPH_SCHEMA_VERSION,
};
pub use bm_core::memory::{
    compile_subject_soul_founding_core, default_agent_subject_id, default_memory_space_id,
    primary_human_subject_id, render_subject_soul_constitutional_block, system_governor_subject_id,
    ActorAttribution, AssistantMessageSettlement, CanonicalTurnDelta, CommittedSessionMessage,
    ConversationCatalogEntry, ConversationCatalogPage, ConversationCatalogPreview, ConversationKey,
    ConversationScope, DeferredGovernanceJobStatus, DeferredGovernanceJobSummary,
    DeferredGovernanceQueueReport, DerivedMemoryPlane, DerivedMemoryRef, GovernanceBindingSpecV1,
    GovernedWriteDecision, HostOpaqueRef, HostRefRelation, HostRefVisibility,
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
    governed_evidence_document_content_digest, AdmittedAgentToolEvidenceV1,
    AgentSkillUsageFeedbackV1, AgentToolExperienceSelectionV1, AgentToolUsageFeedbackV3,
    EvidenceDocumentScope, ExternalGroundedSnippetV1, FacetReportView, ForgettingDecisionReport,
    GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft,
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
    ConversationCompactionModel, MemoryConversationCompactionReport,
    MemoryConversationCompactionRequest, TranscriptCompactionCheckpoint,
};
pub use bm_core::metrics::{
    RuntimeMetricCounters, RuntimeMetricEvidenceSummary, RuntimeMetricsQuery, RuntimeMetricsReport,
    RuntimeMetricsSource, RUNTIME_METRICS_SCHEMA_VERSION,
};
pub use bm_core::orchestrator::PressureLevel;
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
    fingerprint_agent_tool_registry, AgentSkillAccess, AgentSkillDirConfig,
    AgentSkillDirectoryReport, AgentSkillDirectoryWarning, AgentSkillMountReport,
    AgentSkillPackageRecord, AgentSkillPackageStatus, AgentSkillPackageWarning,
    AgentSkillProjectionAudit, AgentSkillProjectionRejection, AgentSkillProjectionSource,
    AgentSkillRecallHit, AgentSkillRefreshPolicy, AgentSkillRegistrySnapshot,
    AgentSkillResourceSummary, AgentSkillScope, AgentSkillTrust, AgentToolDescriptor,
    AgentToolExperienceConfidence, AgentToolExperienceOwnerLocatorV3,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceRecord, AgentToolExperienceStatus,
    AgentToolExperienceStatusReport, AgentToolHint, AgentToolOutcome, AgentToolProjectionAudit,
    AgentToolProjectionRejection, AgentToolRegistryOwner, AgentToolRegistryRef,
    AgentToolRegistryReport, AgentToolRegistryScope, AgentToolRegistrySnapshot,
    AgentToolSelectionReport, ProjectedAgentSkillHint, RuntimeSkillApplicability,
    RuntimeSkillApplicabilityContext, RuntimeSkillApplicabilityTarget,
    RuntimeSkillCapabilityAffinity, RuntimeSkillConstraint, RuntimeSkillConstraintKind,
    RuntimeSkillCreationRef, RuntimeSkillDeliveryDropReason, RuntimeSkillEvidenceBinding,
    RuntimeSkillEvidenceKind, RuntimeSkillFailureMode, RuntimeSkillFeedbackKind,
    RuntimeSkillGovernanceOutcome, RuntimeSkillIntrinsicContract, RuntimeSkillOrigin,
    RuntimeSkillOwnerLocator, RuntimeSkillOwningScope, RuntimeSkillPremise,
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
    MemoryCapabilityPolicy, MemoryEntryRuntimeCapabilityCatalog, MemoryOperationVisibility,
    MemoryPrivacyPolicy, MemoryRuntimeLifecycleCapability, MemoryValidationCapability,
    ProceduralLearningCapability, RuntimeSkillRecallTransport,
};
pub use capability_snapshot::{
    platform_capability_snapshot, platform_capability_snapshot_file_name,
    platform_profile_feature_id, PlatformAdapterSnapshot, PlatformAdapterTransportSnapshot,
    PlatformCapabilitySnapshot, PlatformCompiledFeatureSnapshot, PlatformEntryRuntimeSnapshot,
    PlatformGovernedOperationSnapshot, PlatformGovernedStateSnapshot, PlatformLifecycleSnapshot,
    PlatformMemoryOperationSnapshot, PlatformProceduralLearningSnapshot,
    PlatformValidationSnapshot, PLATFORM_CAPABILITY_SNAPSHOT_SCHEMA,
};
pub use learning::{
    AuthorizedGovernanceEnvelope, CooperativeYieldReason, GovernanceCommitAuthority,
    GovernanceEgressAuthority, GovernanceExecutionOperation, GovernanceExecutionPort,
    GovernanceExecutionPortFailure, GovernanceLeaseHandle, ImmutableGovernanceExecutionBinding,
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
    MemoryGovernanceJobClaimReport, MemoryGovernanceJobClaimRequest,
    MemoryGovernanceJobRenewReport, MemoryGovernanceJobRenewRequest,
    MemoryGovernanceJobRetryReport, MemoryGovernanceJobRetryRequest, MemoryGovernanceJobRunRequest,
    MemoryGovernanceReconcileReport, MemoryGovernanceReconcileRequest,
};

#[allow(unused_imports)]
pub(crate) use ops::{
    MemoryGovernanceBlockKind, MemoryGovernanceClaimedJobBlockReport,
    MemoryGovernanceClaimedJobBlockRequest, MemoryGovernanceClaimedJobYieldRequest,
    MemoryGovernanceJobBlockReport, MemoryGovernanceJobBlockRequest, MemoryGovernanceJobFailReport,
    MemoryGovernanceJobFailRequest, MemoryGovernanceJobResumeRequest,
};

#[cfg(all(test, feature = "sqlite-store"))]
#[allow(unused_imports)]
pub(crate) use ops::MemoryGovernanceJobResumeReport;

#[cfg(all(
    test,
    feature = "sqlite-store",
    not(feature = "nonproduction-replay-harness")
))]
#[allow(unused_imports)]
pub(crate) use ops::{
    MemoryGovernanceActiveJobsReport, MemoryGovernanceActiveJobsRequest,
    MemoryGovernanceReconcileReport, MemoryGovernanceReconcileRequest,
};

#[cfg(not(feature = "nonproduction-replay-harness"))]
#[allow(unused_imports)]
pub(crate) use ops::{
    MemoryGovernanceAttemptAuthorityReport, MemoryGovernanceAttemptAuthorityRequest,
    MemoryGovernanceJobClaimReport, MemoryGovernanceJobClaimRequest,
    MemoryGovernanceJobRetryRequest, MemoryGovernanceJobRunRequest,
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
#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
pub use storage::error::SqliteCompactionReport;
pub use storage::error::{
    InMemoryMutationCapacity, SqliteMutationCapacity, StoreMutationBudgetReport,
};
#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
pub use store::NonproductionStorePreparation;
pub use store::{
    profile_memory_system_kind, DefaultVfsStorageIo, EmbeddedFileWriteCost, EmbeddedStorageIo,
    MemoryStoreHandle, SqliteJournalMode, SqliteOpenObservation, SqliteRepairOutcome,
    SqliteVerificationFinding, SqliteVerificationReport, StoreBackendConfig, StoreBackendKind,
    StoreCapacityBudget, StoreMountMode, StoreOpenReport, StorePathBudget, StoreRepairReport,
};

#[cfg(feature = "nonproduction-replay-harness")]
pub mod nonproduction_replay_harness {
    #[cfg(not(feature = "target-esp"))]
    pub fn soul_layer_address(
        owner: &bm_core::memory::SubjectSoulOwnerV1,
        namespace: &str,
        logical: &str,
    ) -> crate::Result<String> {
        crate::runtime::soul_store::keys::soul_layer_key(owner, namespace, logical)
    }

    #[cfg(not(feature = "target-esp"))]
    pub fn export_memory_space(
        handle: &crate::MemoryStoreHandle,
        request: crate::MemorySpaceExportRequest,
    ) -> crate::Result<crate::MemorySpaceExportReport> {
        crate::export_memory_space_from_platform_with_budget(handle.platform(), request, None)
    }

    #[cfg(not(feature = "target-esp"))]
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

    #[cfg(not(feature = "target-esp"))]
    pub fn import_memory_space(
        handle: &crate::MemoryStoreHandle,
        request: crate::MemorySpaceImportRequest,
    ) -> crate::Result<crate::MemorySpaceImportReport> {
        crate::import_memory_space_from_platform_with_budget(handle.platform(), request, None)
    }

    pub use crate::ops::{
        V32AppendTurnItemsReport, V32BeginTurnReport, V32DeleteRawReport, V32FinishTurnReport,
        V32TransitionLifecycleReport,
    };
    #[cfg(not(feature = "target-esp"))]
    pub use crate::runtime::procedural_store::experience::{
        AgentToolExperienceStoreLimitsV1, AgentToolExperienceStoreMutationOutcomeV1,
        AgentToolExperienceStoreMutationPlanV1,
    };
    #[cfg(not(feature = "target-esp"))]
    pub use crate::runtime::recall_store::evidence_manifest::{
        GovernedEvidenceOwnerClaimBinding, GovernedEvidenceSourceClaimManifest,
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
    };
    #[cfg(not(feature = "target-esp"))]
    pub use crate::runtime::scoped_adapters::replay_harness_ops::{
        ReplayGovernedBatch, ReplayGovernedMutation, ReplayJsonPrecondition,
    };
    pub use crate::storage::config::{
        StoreBackendConfig, StoreBackendKind, StoreCapacityBudget, StorePathBudget,
    };
    pub use crate::storage::error::{
        SqliteJournalMode, StoreMountMode, StoreMutationBatchReport, StoreMutationBudgetReport,
        StoreOpenReport, StoreRepairReport,
    };
    pub use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
    pub use crate::storage::types::{
        MemoryStoreEvent, MemoryStoreEventKind, StoreEventScope, StorePhysicalOwningScope,
        StoreSnapshot, StoreSnapshotExportReport,
    };
    #[cfg(not(feature = "target-esp"))]
    pub use crate::store::ReplayStoreHarness;
    #[cfg(not(feature = "target-esp"))]
    pub type StorePlatform = crate::runtime::scoped_adapters::ScopedStoragePlatform;

    #[cfg(not(feature = "target-esp"))]
    pub const CONVERSATION_META_NAMESPACE: &str =
        crate::storage::schema::CONVERSATION_META_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const CONVERSATION_TRANSCRIPT_TURN_NAMESPACE: &str =
        crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE: &str =
        crate::storage::schema::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE: &str =
        crate::storage::schema::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const GATEWAY_RESPONSE_TURN_MAP_NAMESPACE: &str =
        crate::storage::schema::GATEWAY_RESPONSE_TURN_MAP_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const LONG_TERM_HEAD_MANIFEST_NAMESPACE: &str =
        crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const LONG_TERM_VERSION_MATERIAL_NAMESPACE: &str =
        crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE: &str =
        crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE: &str =
        crate::runtime::recall_store::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE: &str =
        crate::runtime::recall_store::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE: &str =
        crate::runtime::recall_store::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const RUNTIME_SKILL_RECORD_NAMESPACE: &str =
        crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE;
    #[cfg(not(feature = "target-esp"))]
    pub const RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE: &str =
        crate::runtime::recall_store::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE;
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn export_memory_space_from_platform_with_budget(
    platform: &StorePlatform,
    request: MemorySpaceExportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<MemorySpaceExportReport> {
    let report =
        crate::runtime::archive_engine::export_memory_space(platform, request, runtime_budget)?;
    Ok(MemorySpaceExportReport {
        projection_scope: MemorySpaceProjectionScope {
            scope: report.scope,
            private_material_policy: report.private_material_policy,
        },
        archive: MemorySpaceArchive::from_snapshot(report.archive.root, report.archive.snapshot),
        privacy_redactions: report.privacy_redactions,
    })
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn export_memory_space_with_visual_media_from_platform_with_budget(
    platform: &StorePlatform,
    request: MemorySpaceExportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<MemorySpaceExportReport> {
    let report = crate::runtime::archive_engine::export_memory_space_with_visual_media(
        platform,
        request,
        runtime_budget,
    )?;
    Ok(MemorySpaceExportReport {
        projection_scope: MemorySpaceProjectionScope {
            scope: report.scope,
            private_material_policy: report.private_material_policy,
        },
        archive: MemorySpaceArchive::from_snapshot(report.archive.root, report.archive.snapshot),
        privacy_redactions: report.privacy_redactions,
    })
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn import_memory_space_from_platform_with_budget(
    platform: &StorePlatform,
    request: MemorySpaceImportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<MemorySpaceImportReport> {
    let clean = crate::runtime::archive_engine::CleanScopedArchive {
        root: request.archive.root().clone(),
        snapshot: request.archive.snapshot().clone(),
    };
    let report = crate::runtime::archive_engine::import_memory_space(
        platform,
        request.scope,
        request.expected_private_material_policy,
        clean,
        runtime_budget,
    )?;
    Ok(MemorySpaceImportReport {
        imported_scope: report.imported_scope,
        archive_root: report.archive_root,
        deleted_json_docs: report.deleted_json_docs,
        inserted_json_docs: report.inserted_json_docs,
        deleted_events: report.deleted_events,
        inserted_events: report.inserted_events,
    })
}

#[cfg(feature = "target-esp")]
const MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_ID: &str = "beetle-memory.memory-space-archive.v1";
#[cfg(feature = "target-esp")]
const MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_VERSION: u32 = 1;

#[cfg(feature = "target-esp")]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VerifiedMemorySpaceArchiveEnvelopeV1<R, S> {
    envelope_schema_id: String,
    envelope_schema_version: u32,
    root: R,
    snapshot: S,
}

#[cfg(feature = "target-esp")]
#[inline(never)]
fn verify_memory_space_archive_closure(
    root: &GovernedScopeArchiveRootV2,
    snapshot: &StoreSnapshot,
) -> Result<()> {
    if root.schema_version != GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION
        || root.store_schema_id != crate::storage::schema::STORE_SCHEMA_ID
        || root.store_schema_version != crate::storage::schema::STORE_SCHEMA_VERSION
        || snapshot.schema_id != crate::storage::schema::STORE_SCHEMA_ID
        || snapshot.schema_version != crate::storage::schema::STORE_SCHEMA_VERSION
    {
        return Err(Error::config_code(
            "memory_space_archive_codec",
            "archive_schema_mismatch",
        ));
    }
    root.scope.validate()?;
    let json_count: usize = snapshot
        .json
        .values()
        .map(std::collections::BTreeMap::len)
        .sum();
    let blob_count: usize = snapshot
        .blobs
        .values()
        .map(std::collections::BTreeMap::len)
        .sum();
    let mut entries = Vec::with_capacity(
        json_count
            .saturating_add(snapshot.events.len())
            .saturating_add(blob_count),
    );
    for (namespace, docs) in &snapshot.json {
        for (key, value) in docs {
            entries.push(GovernedScopeArchiveEntry::json(namespace, key, value)?);
        }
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
    for (namespace, blobs) in &snapshot.blobs {
        for (key, value) in blobs {
            entries.push(GovernedScopeArchiveEntry::blob(namespace, key, value)?);
        }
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

#[cfg(not(feature = "target-esp"))]
pub(crate) fn encode_verified_memory_space_archive(
    archive: &MemorySpaceArchive,
) -> Result<Vec<u8>> {
    let clean = crate::runtime::archive_engine::CleanScopedArchive {
        root: archive.root().clone(),
        snapshot: archive.snapshot().clone(),
    };
    crate::runtime::archive_engine::encode_verified_archive(&clean)
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn decode_verified_memory_space_archive(bytes: &[u8]) -> Result<MemorySpaceArchive> {
    let clean = crate::runtime::archive_engine::decode_verified_archive(bytes)?;
    Ok(MemorySpaceArchive::from_snapshot(
        clean.root,
        clean.snapshot,
    ))
}

#[cfg(feature = "target-esp")]
pub(crate) fn encode_verified_memory_space_archive(
    archive: &MemorySpaceArchive,
) -> Result<Vec<u8>> {
    verify_memory_space_archive_closure(archive.root(), archive.snapshot())?;
    let envelope = VerifiedMemorySpaceArchiveEnvelopeV1 {
        envelope_schema_id: MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_ID.to_string(),
        envelope_schema_version: MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_VERSION,
        root: archive.root(),
        snapshot: archive.snapshot(),
    };
    bm_core::compact_runtime::json::to_vec(&envelope)
        .map_err(|error| Error::config("memory_space_archive_codec", error.to_string()))
}

#[cfg(feature = "target-esp")]
pub(crate) fn decode_verified_memory_space_archive(bytes: &[u8]) -> Result<MemorySpaceArchive> {
    let envelope: VerifiedMemorySpaceArchiveEnvelopeV1<GovernedScopeArchiveRootV2, StoreSnapshot> =
        bm_core::compact_runtime::json::from_slice(bytes)
            .map_err(|error| Error::config("memory_space_archive_codec", error.to_string()))?;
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

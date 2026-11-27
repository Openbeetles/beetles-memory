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

mod capability;
mod capability_snapshot;
mod governed_report;
mod learning;
mod local_time;
pub use bm_core::memory::{
    derive_contextual_user_attribution, AdmittedMethodLearningInputV1, ExternalContentCategoryV1,
    ExternalContentCompletenessV1, MethodAdoptionEvidenceV1, MethodAdoptionStatusV1,
    MethodContentRefV1, MethodLearningInputV1, MethodLearningMaterialDispositionV1,
    MethodLearningMaterialPurposeV1, MethodLearningMaterialRejectionV1,
    MethodLearningMaterialSourceV1, MethodLearningMaterialV1, MethodTaskEvaluationV1,
    MethodTaskEvaluatorV1, MethodTaskOutcomeV1, PerceptionCapabilitySnapshot,
    PerceptionCapabilityState, PerceptionEpisodeSourceRef, PerceptionInputEnvelope,
    PerceptionModality, PerceptionRetentionCeiling, PerceptionScope, PerceptionSource,
    PerceptionSourceKey, PerceptionSourceKind, PerceptionSourceRef, PerceptionTime,
    PerceptionUnavailableReason, TranscriptExternalContentManifestV1,
    TranscriptExternalContentUseV1, UserLocalTimeContext, VisualAttributionDecision,
    VisualAttributionInput, VisualCaptureContext, VisualCaptureForm, VisualDeviceUse, VisualFrame,
    VisualFrameStream, VisualImage, VisualInput, VisualMediaUnit, VisualObservation,
    VisualSceneAttributionEvidence, VisualVideo, VisualView,
};
pub use local_time::{
    SystemUserLocalTimeProvider, UnavailableUserLocalTimeProvider, UserLocalTimeProvider,
};
mod mutation_capability;
mod perception;
pub use perception::{
    HostSentVisualPart, HostVisualDeliveryReceipt, PerceptionHostHandle,
    ProviderVisualDeliveryPacket, ProviderVisualPart, ProviderVisualWireRole,
    UserVisualAttachmentBinding, VisualDeliveryProof, VisualDeliveryProofLevel,
    VisualInferenceAuthorization, VisualSourceAuthorization, VisualSourceRevocation,
    VisualSubmissionReport, VisualToolRegistrySnapshot, VisualTurnPosition,
};
mod ops;
#[cfg(feature = "nonproduction-replay-harness")]
mod p8_semantic_off_run;
mod runtime;
pub use runtime::perception_memory::{
    BeetleVisualInferenceClient, BeetleVisualInferenceRequest, BeetleVisualInferenceResponse,
    VisualMemoryDeleteReport, VisualMemoryEntry, VisualMemoryObservationDecision,
};
mod store;
mod store_internal;

use ops::MemorySpaceScope;

pub use governed_report::*;
pub use mutation_capability::{
    MemoryMutationCapability, MemoryMutationCapabilityCatalog, MemoryMutationReliability,
    MemoryMutationSurface,
};
#[cfg(feature = "nonproduction-replay-harness")]
pub use p8_semantic_off_run::*;
pub(crate) use store_internal::*;

use std::collections::{BTreeMap, BTreeSet};

use store_internal::{StorePlatform, StoreSnapshot};

pub use bm_core::agent::{ActiveWorkKind, ActiveWorkRecord, ForegroundWorkStatus};
#[cfg(feature = "nonproduction-replay-harness")]
pub use bm_core::budget::NonproductionRuntimeBudgetLimits;
pub use bm_core::budget::{
    AdapterRuntimeBudget, FacetRecallRuntimeBudget, GovernedStateRuntimeBudget,
    GraphExpansionRuntimeBudget, LlmGatewayBudget, MaintenanceBudget, MemoryCoreBudget,
    MutationOperationReceiptCapacityExhaustion, MutationOperationReceiptQuota,
    MutationOperationReceiptRetentionPolicy, ProjectionRenderBudget, ProjectionSourceBudget,
    ProviderModelContextLimit, RecallDeliveryRuntimeBudget, RuntimeBudgetReadmissionRequired,
    RuntimeBudgetReport, RuntimeJobBudget, RuntimeRetentionQuotaReport, StoreRuntimeBudget,
    TranscriptGovernanceBudget,
};
pub use bm_core::feature_gate::{ProfileId, RoleFeature, TargetFeature};
pub use bm_core::llm::{
    LlmClient, LlmHttpClient, LlmModelCompat, LlmResponse, Message, StopReason, ToolChoicePolicy,
    ToolSpec,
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
    rerank_recall_with_temporal_graph_and_facets, CompactMemoryGraph, DroppedProjectionCandidate,
    EvidenceBacklink, FacetCoverageSelectionReport, FacetRankFusionCandidateReport,
    FacetRankFusionReport, GraphFacetPropagationContext, GraphRecallCandidateScore,
    GraphRecallExpansionBudget, GraphRecallExpansionBudgetReport, GraphRecallRerankReport,
    MemoryAutopilotInput, MemoryGraphBacklinkMembership, MemoryGraphDependencyRef, MemoryGraphEdge,
    MemoryGraphEdgeKind, MemoryGraphEdgeMembership, MemoryGraphEvidence, MemoryGraphNode,
    MemoryGraphNodeKind, MemoryGraphNodeMembership, MemoryGraphOwnerBinding,
    MemoryGraphPersistencePlan, MemoryGraphReadChainValidation, MemoryGraphRecallIndexDoc,
    MemoryGraphRevisionDoc, MemoryGraphScopeManifest, PrivateDisclosureIntegrityGuard,
    PrivateMaterialRedactionReport, ProceduralMemoryPromotionInput,
    ProceduralMemoryPromotionPolicy, ProceduralMemoryPromotionReport, ProjectionBudgetDecision,
    ProjectionFaithfulnessCheck, ProjectionPrivacyDecision, QueryFacetInput,
    RelationshipBoundaryAudit, SkillEvolutionReport, SoulCompactDigest, SoulFeedbackReport,
    SoulGrowthDecision, SoulGrowthProposal, SoulKernel2GateReport, SoulRegressionSuite,
    SubjectProjectionBoundaryProtocolReport, SubjectProjectionMountReport, SubjectProjectionReport,
    SubjectProjectionWorkIntegrityReport, TemporalMemoryGraphBuildReport,
    TemporalMemoryGraphGateReport, TemporalValidity, VaultManifest, VaultMigrationPreflight,
    WorkbenchApiMap, WorkbenchSurface, MEMORY_GRAPH_SCHEMA_VERSION,
};
pub use bm_core::memory::{
    build_long_term_memory_extraction_input, inspect_archive_recall,
    inspect_continuity_capsule_recall, inspect_memory_hygiene, inspect_personality_governance,
    inspect_runtime_skill_recall, inspect_shared_factual_recall, inspect_task_recall,
    inspect_working_recall, load_prompt_memory_context, recall_long_term_memory_block,
    run_post_reply_memory_maintenance, search_archive_records_detailed,
    ArchivePromptSelectionReport, ArchiveSearchHit, ArchiveSearchQueryReport, ContinuityCapsule,
    ContinuityCapsuleKind, ContinuityCapsuleMaintenanceOutcome, ContinuityCapsuleOperatorSummary,
    ContinuityCapsuleScopeKind, ContinuityCapsuleSource, ContinuityCapsuleStatus,
    ContinuitySnapshotKindCount, ContinuitySnapshotManifest, CoreRevisionConflictClass,
    CoreRevisionCorrectionKind, CoreRevisionGovernanceDigest, CoreRevisionOutcome,
    CoreRevisionTimelineEntry, CrossPlanePlaneSignal, CrossPlaneRerankCandidate,
    CrossPlaneRerankResult, IngressKind, IntelligenceReplayAlert, IntelligenceReplayAlertCode,
    IntelligenceReplayInspection, IntelligenceReplayTurnDigest, LongTermMemoryConfidence,
    LongTermMemoryDraft, LongTermMemoryEntry, LongTermMemoryEvidenceState, LongTermMemoryFreshness,
    LongTermMemoryKind, LongTermMemoryProvenance, LongTermMemoryQuery, LongTermMemorySlot,
    LongTermMemorySourceScope, LongTermMemorySourceType, LongTermMemoryStaleHint,
    MemoryHygieneInspection, MemoryProfile, MemorySystemKind as MemoryRuntimeSystemKind,
    ParsedLongTermMemoryExtraction, PersonalityClosureReport, PersonalityGovernanceEvent,
    PersonalityGovernanceInspection, PersonalityGovernanceRepairAction,
    PersonalityGovernanceRepairPlan, PersonalityRelationshipApplicability,
    PersonalityRuntimeGovernanceGate, PostReplyMemoryMaintenanceContext,
    PostReplyMemoryMaintenanceInput, PostReplyMemoryMaintenanceOutcome, ProjectionSourceAuthority,
    PromptMemoryContext, PromptMemoryContextParams, PromptParticipationPlan,
    PromptProjectionSource, PromptProjectionSurfaceRole, PromptRecallIntent, RecallCandidate,
    RecallPlane, RecallQuery, RecallSelectionReport, RelationshipConstitutionAudit,
    SharedFactualPlaneObservation, SharedFactualPlaneSnapshot, SharedFactualReconcileAction,
    WorkingRecallInspection,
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
    ConversationKey, ConversationScope, DeferredGovernanceJobStatus, DeferredGovernanceJobSummary,
    DeferredGovernanceQueueReport, DerivedMemoryPlane, DerivedMemoryRef, GovernedWriteDecision,
    HostOpaqueRef, HostRefRelation, HostRefVisibility, HumanSoulLifecycleConfirmationV1,
    LongTermInvalidationContract, LongTermInvalidationReasonCode, MemoryCandidateContent,
    MemoryCandidateSemanticDecision, MemoryCandidateSemanticJudgment, MemoryCandidateTarget,
    MemoryEvidenceAuthority, MemoryGovernancePolicyMutation, MemoryGovernancePolicyRef,
    MemoryGovernanceSelector, MemoryGovernanceSuppressionDuration, MemoryLongTermControlDecision,
    MemoryLongTermControlView, MemoryLongTermGovernancePolicy, MemoryLongTermMutation,
    MemoryLongTermSelector, MemoryLongTermTarget, MemoryMutationEffect,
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
    TranscriptQueryCursor, TranscriptRedactionReason, TranscriptRedactionReportItem,
    TranscriptRedactionState, TranscriptRepairIssue, TranscriptRepairIssueKind,
    TranscriptRepairReport, TranscriptReplayAudit, TranscriptReplayView, TranscriptSearchExcerpt,
    TranscriptSearchHit, TranscriptSearchLifecycle, TranscriptSearchPage, TranscriptSearchSort,
    TranscriptTimelineAnchor, TranscriptTimelinePage, TranscriptTurnPage, TranscriptTurnRecord,
    TranscriptUtcRange, VerifiedSubjectSoulReadViewV1, SUBJECT_SOUL_MAX_CLAUSES_PER_FIELD,
    SUBJECT_SOUL_MAX_CLAUSE_CHARS, SUBJECT_SOUL_MAX_TOTAL_CHARS, SUBJECT_SOUL_SCHEMA_VERSION,
};
pub use bm_core::memory::{
    governed_evidence_document_content_digest, governed_evidence_source_locator_digest,
    AdmittedAgentToolEvidenceV1, AgentSkillUsageFeedbackV1, AgentToolExperienceSelectionV1,
    AgentToolUsageFeedbackV3, FacetReportView, ForgettingDecisionReport,
    GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft,
    GovernedEvidenceDocumentSourceKind, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    GovernedOwnerTermination, GovernedOwnerTransition, GovernedRecallEligibility,
    GovernedRecallEligibilityReason, GovernedSourceLifecycleError, LongTermMemoryGovernedContent,
    LongTermMemoryHeadManifest, LongTermMemoryRetainedRevisionDigest,
    LongTermMemoryVersionMaterial, LongTermMemoryVersionOrigin, LongTermMemoryVersionScopeManifest,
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
    ToolMethodEvidenceV1, GOVERNED_EVIDENCE_DOCUMENT_SCHEMA_VERSION,
    LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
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
pub use bm_core::IdleMemoryForgeAdjudicationState;
pub use bm_core::{Error, ErrorClass, Result};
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
    AuthorizedGovernanceEnvelope, GovernanceEgressAuthority, GovernanceExecutionOperation,
    GovernanceExecutionPort, GovernanceExecutionPortFailure, ImmutableGovernanceExecutionBinding,
    MemoryLearningAttachmentIdentity, MemoryLearningAttachmentStatusAuthority,
    MemoryLearningCycleOutcome, MemoryLearningCycleRequest, MemoryLearningEngine,
    MemoryLearningServiceControlAuthorities, MemoryLearningServiceControlAuthority,
    MemoryLearningServiceControlOperation, MemoryLearningServiceStatusAuthority,
    MemoryLearningStateReport, MemoryLearningWakeSink, MemoryMethodTrialCandidate,
    MemoryMethodTrialReport, MemoryMethodTrialRequest, MemoryProceduralLearningRunReport,
    MemoryProceduralLearningStateReport, MemoryProceduralProducerControlReport,
    MemoryProceduralProducerControlRequest, MemoryProceduralReconciliationRecoveryTarget,
    MemoryProceduralReconciliationResumeReport, MemoryProceduralReconciliationResumeRequest,
    MemoryProceduralReconciliationRunReport, MemoryProceduralReconciliationStatusReport,
    MemoryProceduralReconciliationStatusRequest, MemoryProceduralSubmissionCapability,
};
#[cfg(feature = "nonproduction-replay-harness")]
pub use ops::GovernedRuntimeSkillWriteInput;
pub use ops::{
    GovernedScopeArchiveEntry, GovernedScopeArchiveRootV2, MemoryArchiveScope, MemoryCloseReport,
    MemoryCloseRequest, MemoryConsolidationReport, MemoryConsolidationState,
    MemoryConversationListReport, MemoryConversationListRequest, MemoryEvalEvidenceApplicability,
    MemoryEvalQuestionEvaluation, MemoryEvalRecallAblationReport, MemoryEvalRecallAblationSlice,
    MemoryEvalRecallAtK, MemoryEvalRecallBenchmarkContext, MemoryEvalRecallCandidate,
    MemoryEvalRecallCandidateEvidenceBinding, MemoryEvalRecallCandidateRenderLoss,
    MemoryEvalRecallCandidateSelectionLoss, MemoryEvalRecallEvidenceGroupCoverage,
    MemoryEvalRecallEvidenceRefIndexEntry, MemoryEvalRecallFacetStageDiagnostics,
    MemoryEvalRecallGoldRank, MemoryEvalRecallGraphDistanceToGold, MemoryEvalRecallLossEntry,
    MemoryEvalRecallLossLedger, MemoryEvalRecallMetrics, MemoryEvalRecallPrivacyReport,
    MemoryEvalRecallReport, MemoryEvalRecallRequest, MemoryEvalRecallStageCandidateMatch,
    MemoryEvalRecallStageDiagnostics, MemoryEvalRecallStageEvidenceRefs,
    MemoryEvidenceDocumentMutation, MemoryEvidenceDocumentReadReport,
    MemoryEvidenceDocumentReadRequest, MemoryEvidenceDocumentView,
    MemoryEvidenceDocumentWriteSummary, MemoryEvidenceRefView, MemoryEvidenceRefVisibility,
    MemoryFacetRecallIndexReport, MemoryGovernanceBindingInstallReport,
    MemoryGovernanceBindingInstallRequest, MemoryGovernanceCredentialChangedReport,
    MemoryGovernanceCredentialChangedRequest, MemoryGovernanceJobRunReport,
    MemoryGovernanceJobStatusReport, MemoryGovernanceJobStatusRequest,
    MemoryGovernancePolicyMutationReport, MemoryGovernanceProviderPermissionChangedReport,
    MemoryGovernanceProviderPermissionChangedRequest, MemoryGraphIntegrityMaintenanceReport,
    MemoryGraphIntegrityMaintenanceRequest, MemoryGraphRecallIndexReport, MemoryInspectionReport,
    MemoryInspectionRequest, MemoryLongTermDetailReport, MemoryLongTermDetailRequest,
    MemoryLongTermListReport, MemoryLongTermListRequest, MemoryLongTermMutationReport,
    MemoryLongTermMutationRequest, MemoryLongTermPolicyDetailReport,
    MemoryLongTermPolicyDetailRequest, MemoryLongTermPolicyListReport,
    MemoryLongTermPolicyListRequest, MemoryLongTermPolicyRequest, MemoryLongTermPolicyView,
    MemoryMaintenanceReport, MemoryMaintenanceRequest, MemoryMutationExecution,
    MemoryProceduralLearningIntentReport, MemoryProjectionAuditReport,
    MemoryProjectionGatewayAuditView, MemoryProjectionOutput, MemoryProjectionPrivateGateAudit,
    MemoryProjectionReport, MemoryProjectionRequest, MemoryProjectionSafeAuditReport,
    MemoryProjectionSectionAudit, MemoryProjectionSourceAudit, MemoryRecallDeliveryReport,
    MemoryRecallDeliverySafeView, MemoryRecallRenderDecision, MemoryRecallRenderDropReason,
    MemoryRecallReport, MemoryRecallRequest, MemoryRecallSelectionDecision,
    MemoryRecallSelectionDropReason, MemoryRecallTemporalOperation, MemoryRecoverReport,
    MemoryRecoverRequest, MemoryRenderedEvidenceCapsule, MemoryReplayReport, MemoryReplayRequest,
    MemoryRetentionCompactionReport, MemoryRetentionCompactionRequest, MemorySpaceArchive,
    MemorySpaceExportReport, MemorySpaceExportRequest, MemorySpaceImportConflict,
    MemorySpaceImportReport, MemorySpaceImportRequest, MemorySpacePrivateMaterialPolicy,
    MemorySpaceProjectionScope, MemoryTranscriptActivityReport, MemoryTranscriptActivityRequest,
    MemoryTranscriptAttrWriteReport, MemoryTranscriptAttrWriteRequest,
    MemoryTranscriptCommitReport, MemoryTranscriptCommitRequest, MemoryTranscriptExportReport,
    MemoryTranscriptExportRequest, MemoryTranscriptLifecycleReport,
    MemoryTranscriptLifecycleRequest, MemoryTranscriptRepairReport, MemoryTranscriptRepairRequest,
    MemoryTranscriptReplayReport, MemoryTranscriptReplayRequest, MemoryTranscriptSearchReport,
    MemoryTranscriptSearchRequest, MemoryTranscriptSearchScope, MemoryTranscriptTimelineReport,
    MemoryTranscriptTimelineRequest, MemoryTurnFinalizeReport, MemoryTurnFinalizeRequest,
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

#[cfg(feature = "nonproduction-replay-harness")]
pub use ops::{
    MemoryGovernanceActiveJobsReport, MemoryGovernanceActiveJobsRequest,
    MemoryGovernanceAttemptAuthorityReport, MemoryGovernanceAttemptAuthorityRequest,
    MemoryGovernanceBlockKind, MemoryGovernanceClaimedJobBlockReport,
    MemoryGovernanceClaimedJobBlockRequest, MemoryGovernanceJobBlockReport,
    MemoryGovernanceJobBlockRequest, MemoryGovernanceJobClaimReport,
    MemoryGovernanceJobClaimRequest, MemoryGovernanceJobFailReport, MemoryGovernanceJobFailRequest,
    MemoryGovernanceJobRenewReport, MemoryGovernanceJobRenewRequest,
    MemoryGovernanceJobResumeReport, MemoryGovernanceJobResumeRequest,
    MemoryGovernanceJobRetryReport, MemoryGovernanceJobRetryRequest, MemoryGovernanceJobRunRequest,
    MemoryGovernanceReconcileReport, MemoryGovernanceReconcileRequest,
};

#[cfg(not(feature = "nonproduction-replay-harness"))]
pub(crate) use ops::{
    MemoryGovernanceActiveJobsReport, MemoryGovernanceActiveJobsRequest,
    MemoryGovernanceAttemptAuthorityReport, MemoryGovernanceAttemptAuthorityRequest,
    MemoryGovernanceBlockKind, MemoryGovernanceClaimedJobBlockReport,
    MemoryGovernanceClaimedJobBlockRequest, MemoryGovernanceJobBlockReport,
    MemoryGovernanceJobBlockRequest, MemoryGovernanceJobClaimReport,
    MemoryGovernanceJobClaimRequest, MemoryGovernanceJobFailReport, MemoryGovernanceJobFailRequest,
    MemoryGovernanceJobRenewReport, MemoryGovernanceJobRenewRequest,
    MemoryGovernanceJobResumeReport, MemoryGovernanceJobResumeRequest,
    MemoryGovernanceJobRetryReport, MemoryGovernanceJobRetryRequest, MemoryGovernanceJobRunRequest,
    MemoryGovernanceReconcileReport, MemoryGovernanceReconcileRequest,
};
pub use runtime::{
    MemoryAuditEvent, MemoryAuditSink, MemoryClock, MemoryIdentity, MemoryRuntime,
    MemoryRuntimeBuilder, MemoryRuntimeConfig, MemoryScope, NoopMemoryAuditSink,
    RuntimeBudgetLease, SystemMemoryClock,
};
#[cfg(feature = "nonproduction-replay-harness")]
pub use store::NonproductionStorePreparation;
pub use store::{
    profile_memory_system_kind, MemoryStoreHandle, StoreBackendConfig, StoreBackendKind,
    StoreCapacityBudget, StoreOpenReport, StorePathBudget, StoreRepairPolicy, StoreRepairReport,
};

#[cfg(feature = "nonproduction-replay-harness")]
pub mod nonproduction_replay_harness {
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
    #[cfg(feature = "sqlite-store")]
    pub use crate::store_internal::SqliteStoreEngine;
    pub use crate::store_internal::{
        AgentToolExperienceStoreLimitsV1, AgentToolExperienceStoreMutationOutcomeV1,
        AgentToolExperienceStoreMutationPlanV1, EmbeddedStoreEngine, FileStoreEngine,
        InMemoryStoreEngine, MemoryStoreEvent, MemoryStoreEventKind, StoreBackendConfig,
        StoreBackendKind, StoreBlobAddress, StoreCapacityBudget, StoreConsistentBlobRead,
        StoreConsistentJsonRead, StoreConsistentReadRequest, StoreConsistentReadResult,
        StoreEngine, StoreEngineMutation, StoreEventLog, StoreEventScope, StoreJsonAddress,
        StoreJsonPrecondition, StoreMutation, StoreMutationBatch, StoreMutationBatchReport,
        StoreMutationBudgetReport, StoreOpenReport, StorePathBudget, StorePhysicalOwningScope,
        StorePlatform, StoreRepairPolicy, StoreRepairReport, StoreSchemaManifest,
        StoreScopedProjectionReplaceReport, StoreScopedProjectionReplaceRequest,
        StoreScopedProjectionScope, StoreSnapshot, StoreSnapshotBlob, StoreSnapshotExportReport,
        StoreSnapshotImportReport, StoreSnapshotJsonDoc, StoreSnapshotReplaceReport,
        StoreTransactionReport, StoreTransactionRequest, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
    };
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

pub(crate) fn export_memory_space_from_platform_with_budget(
    platform: &StorePlatform,
    request: MemorySpaceExportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<MemorySpaceExportReport> {
    export_memory_space_from_platform_impl(platform, request, runtime_budget, false)
}

pub(crate) fn export_memory_space_with_visual_media_from_platform_with_budget(
    platform: &StorePlatform,
    request: MemorySpaceExportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<MemorySpaceExportReport> {
    if request.private_material_policy != MemorySpacePrivateMaterialPolicy::IncludePrivate
        || !matches!(request.scope, MemoryArchiveScope::Subject { .. })
    {
        return Err(Error::config(
            "memory_space_export",
            "explicit visual media export requires a private subject scope",
        ));
    }
    export_memory_space_from_platform_impl(platform, request, runtime_budget, true)
}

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
    let (mut snapshot, projection_report) = if include_visual_media {
        platform
            .export_memory_space_projection_with_visual_media_report(&store_scope, runtime_budget)?
    } else {
        platform.export_memory_space_projection_with_report(&store_scope, runtime_budget)?
    };
    let mut privacy_redactions = if let Some(subject_scope) = &subject_scope {
        project_memory_space_snapshot(
            &mut snapshot,
            subject_scope,
            private_material_policy.includes_private(),
            include_visual_media,
            projection_report.operation_capacity,
            projection_report.max_retained_long_term_revisions_per_owner,
        )?
    } else {
        project_shared_program_snapshot(&mut snapshot, &store_scope, private_material_policy)?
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
struct VerifiedMemorySpaceArchiveEnvelopeV1 {
    envelope_schema_id: String,
    envelope_schema_version: u32,
    root: GovernedScopeArchiveRootV2,
    snapshot: StoreSnapshot,
}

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

pub(crate) fn encode_verified_memory_space_archive(
    archive: &MemorySpaceArchive,
) -> Result<Vec<u8>> {
    verify_memory_space_archive_closure(archive.root(), archive.snapshot())?;
    let envelope = VerifiedMemorySpaceArchiveEnvelopeV1 {
        envelope_schema_id: MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_ID.to_string(),
        envelope_schema_version: MEMORY_SPACE_ARCHIVE_ENVELOPE_SCHEMA_VERSION,
        root: archive.root().clone(),
        snapshot: archive.snapshot().clone(),
    };
    serde_json::to_vec(&envelope)
        .map_err(|error| Error::config("memory_space_archive_codec", error.to_string()))
}

pub(crate) fn decode_verified_memory_space_archive(bytes: &[u8]) -> Result<MemorySpaceArchive> {
    let envelope: VerifiedMemorySpaceArchiveEnvelopeV1 = serde_json::from_slice(bytes)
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

fn store_scoped_projection_scope(
    scope: &MemoryArchiveScope,
) -> Result<store_internal::StoreScopedProjectionScope> {
    match scope {
        MemoryArchiveScope::Subject {
            memory_space_id,
            mounted_subject_id,
        } => store_internal::StoreScopedProjectionScope::subject(
            memory_space_id.clone(),
            mounted_subject_id.clone(),
        ),
        MemoryArchiveScope::SharedProgram { memory_space_id } => {
            store_internal::StoreScopedProjectionScope::shared_program(memory_space_id.clone())
        }
    }
}

fn project_shared_program_snapshot(
    snapshot: &mut StoreSnapshot,
    scope: &store_internal::StoreScopedProjectionScope,
    private_material_policy: MemorySpacePrivateMaterialPolicy,
) -> Result<usize> {
    let before = snapshot
        .json_docs
        .len()
        .saturating_add(snapshot.events.len());
    if !private_material_policy.includes_private() {
        snapshot
            .json_docs
            .retain(|doc| !snapshot_doc_requires_private_export(doc));
        snapshot.events.retain(|event| {
            !is_private_snapshot_namespace(&event.plane)
                && !is_private_snapshot_key(&event.record_key)
        });
    }
    store_internal::validate_scoped_projection_governed_closure(snapshot, scope)?;
    snapshot.schema_manifest.projection_scope =
        store_internal::schema::StoreProjectionScope::MemorySpace {
            memory_space_id: scope.memory_space_id.clone(),
            physical_owning_scope: scope.physical_owning_scope.clone(),
            includes_private: private_material_policy.includes_private(),
        };
    let after = snapshot
        .json_docs
        .len()
        .saturating_add(snapshot.events.len());
    Ok(before.saturating_sub(after))
}

fn governed_scope_archive_root_from_snapshot(
    snapshot: &StoreSnapshot,
    scope: MemoryArchiveScope,
    private_material_policy: MemorySpacePrivateMaterialPolicy,
) -> Result<GovernedScopeArchiveRootV2> {
    if !snapshot.blobs.is_empty() && !private_material_policy.includes_private() {
        return Err(Error::config(
            "governed_scope_archive_root",
            "visual media requires an explicit private archive",
        ));
    }
    let scoped = store_scoped_projection_scope(&scope)?;
    let media_owners = store_internal::scoped_visual_media_owners(&scoped, &snapshot.json_docs)?;
    if media_owners.len() != snapshot.blobs.len() {
        return Err(Error::config(
            "governed_scope_archive_root",
            "visual media archive omits or adds an owned blob",
        ));
    }
    let mut entries = Vec::with_capacity(
        snapshot
            .json_docs
            .len()
            .saturating_add(snapshot.events.len()),
    );
    for document in &snapshot.json_docs {
        entries.push(GovernedScopeArchiveEntry::json(
            &document.namespace,
            &document.key,
            &document.value,
        )?);
    }
    for event in &snapshot.events {
        entries.push(GovernedScopeArchiveEntry::event(
            &event.plane,
            &event.event_id,
            &serde_json::to_value(event)
                .map_err(|error| Error::config("governed_scope_archive_root", error.to_string()))?,
        )?);
    }
    for blob in &snapshot.blobs {
        let owner = media_owners.get(&blob.key).ok_or_else(|| {
            Error::config(
                "governed_scope_archive_root",
                "blob has no typed visual owner",
            )
        })?;
        if blob.namespace != store_internal::perception::PERCEPTION_MEDIA_NAMESPACE
            || blob.value.len() != owner.byte_len
            || format!(
                "sha256:{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(&blob.value)
            ) != owner.sha256
        {
            return Err(Error::config(
                "governed_scope_archive_root",
                "visual media bytes differ from their typed owner",
            ));
        }
        entries.push(GovernedScopeArchiveEntry::blob(
            &blob.namespace,
            &blob.key,
            &blob.value,
        )?);
    }
    GovernedScopeArchiveRootV2::build(scope, private_material_policy, entries)
}

fn project_memory_space_snapshot(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    include_private: bool,
    include_visual_media: bool,
    capacity: StoreCapacityBudget,
    max_retained_long_term_revisions_per_owner: usize,
) -> Result<usize> {
    let privacy_redactions = (!include_private).then(|| count_private_snapshot_entries(snapshot));

    validate_memory_space_projection_ownership(snapshot, scope, capacity)?;
    let store_scope = store_internal::StoreScopedProjectionScope::subject(
        scope.memory_space_id.clone(),
        scope.mounted_subject_id.clone(),
    )?;
    store_internal::validate_scoped_projection_governed_closure(snapshot, &store_scope)?;
    let procedural_redactions = redact_procedural_archive_evidence(snapshot)?;
    snapshot.events.retain(|event| {
        event.scope.memory_space_id == scope.memory_space_id
            && event.scope.subject_id == scope.mounted_subject_id
    });

    // Ordinary archives retain the governed semantic episode only. The explicit
    // media path carries typed visual blobs under the same scoped read fence.
    if !include_visual_media {
        snapshot.blobs.clear();
    }

    if !include_private {
        redact_private_snapshot_entries(
            snapshot,
            scope,
            capacity.kv_max_entries,
            max_retained_long_term_revisions_per_owner,
        )?;
    }
    // Historical episode authorization travels with an archive. A live source
    // grant belongs to the destination Store and must never travel with it.
    snapshot.json_docs.retain(|document| {
        document.namespace != store_internal::perception::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
    });
    store_internal::perception::rebuild_perception_archive_roots(snapshot)?;
    validate_projected_evidence_source_claim_closure(
        snapshot,
        &scope.memory_space_id,
        capacity.kv_max_entries,
    )?;
    store_internal::validate_scoped_projection_governed_closure(snapshot, &store_scope)?;
    snapshot.schema_manifest.projection_scope =
        store_internal::schema::StoreProjectionScope::MemorySpace {
            memory_space_id: scope.memory_space_id.clone(),
            physical_owning_scope: store_internal::StorePhysicalOwningScope::Subject {
                mounted_subject_id: scope.mounted_subject_id.clone(),
            },
            includes_private: include_private,
        };
    Ok(privacy_redactions
        .unwrap_or(0)
        .saturating_add(procedural_redactions))
}

fn validate_public_procedural_archive_boundary(snapshot: &StoreSnapshot) -> Result<()> {
    for doc in &snapshot.json_docs {
        if store_internal::json_document_is_protected_owner(&doc.namespace, &doc.value)? {
            return Err(Error::config(
                "memory_space_import",
                "public archive cannot import protected owner or worker state",
            ));
        }
        if doc.namespace == "conversation_transcript" {
            let record: bm_core::memory::TranscriptTurnRecord =
                serde_json::from_value(doc.value.clone()).map_err(|_| {
                    Error::config("memory_space_import", "invalid transcript archive record")
                })?;
            if record.learning_evidence.is_some() || !record.tool_observations.is_empty() {
                return Err(Error::config(
                    "memory_space_import",
                    "public archive cannot restore raw procedural evidence",
                ));
            }
        }
    }
    Ok(())
}

fn public_procedural_transcript_projection(
    record: &bm_core::memory::TranscriptTurnRecord,
) -> bm_core::memory::TranscriptTurnRecord {
    let mut projected = record.clone();
    projected.learning_evidence = None;
    projected.tool_observations.clear();
    projected
}

fn redact_procedural_archive_evidence(snapshot: &mut StoreSnapshot) -> Result<usize> {
    let before = snapshot.json_docs.len();
    let docs = std::mem::take(&mut snapshot.json_docs);
    for doc in docs {
        if !store_internal::json_document_is_protected_owner(&doc.namespace, &doc.value)? {
            snapshot.json_docs.push(doc);
        }
    }
    let mut redactions = before.saturating_sub(snapshot.json_docs.len());
    for doc in &mut snapshot.json_docs {
        if doc.namespace != "conversation_transcript" {
            continue;
        }
        let record: bm_core::memory::TranscriptTurnRecord =
            serde_json::from_value(doc.value.clone()).map_err(|_| {
                Error::config("memory_space_export", "invalid transcript archive record")
            })?;
        let projected = public_procedural_transcript_projection(&record);
        if projected != record {
            // A public archive is a disclosed projection, not a raw backup of the
            // learning worker. Preserve chat identity/content without exporting
            // tool results or creating a replayable feedback authority.
            doc.value = serde_json::to_value(projected)
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            redactions = redactions.saturating_add(1);
        }
    }
    if redactions != 0 {
        rebuild_disclosed_recall_manifest_closure(snapshot)?;
    }
    Ok(redactions)
}

fn validate_memory_space_projection_ownership(
    snapshot: &StoreSnapshot,
    scope: &MemorySpaceScope,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    let scoped_store_scope = store_internal::StoreScopedProjectionScope {
        memory_space_id: scope.memory_space_id.clone(),
        physical_owning_scope: store_internal::StorePhysicalOwningScope::Subject {
            mounted_subject_id: scope.mounted_subject_id.clone(),
        },
    };
    let docs = snapshot
        .json_docs
        .iter()
        .map(|doc| ((doc.namespace.clone(), doc.key.clone()), doc.value.clone()))
        .collect::<BTreeMap<_, _>>();
    let namespaces = docs
        .keys()
        .map(|(namespace, _)| namespace.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let owned_addresses = store_internal::scoped_projection_json_addresses(
        &namespaces,
        &docs,
        &scoped_store_scope,
        capacity,
    )?;
    for doc in &snapshot.json_docs {
        let address = (doc.namespace.clone(), doc.key.clone());
        if !owned_addresses.contains(&address) {
            return Err(Error::config(
                "memory_space_export",
                format!(
                    "projection contains an unowned or cross-scope document: {}/{}",
                    doc.namespace, doc.key
                ),
            ));
        }
    }
    Ok(())
}

#[derive(Default)]
struct ProjectedEvidenceSourceClaimScope {
    owner_keys: Vec<String>,
    expected_claim_keys: Vec<String>,
    actual_claim_keys: Vec<String>,
    manifest: Option<store_internal::schema::GovernedEvidenceSourceClaimManifest>,
}

fn validate_projected_evidence_source_claim_closure(
    snapshot: &StoreSnapshot,
    memory_space_id: &str,
    max_scope_entries: usize,
) -> Result<()> {
    let mut scopes = BTreeMap::<String, ProjectedEvidenceSourceClaimScope>::new();
    for doc in &snapshot.json_docs {
        if doc.namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
            let owner = serde_json::from_value::<bm_core::memory::GovernedEvidenceDocument>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            if owner.memory_space_id != memory_space_id || owner.physical_key != doc.key {
                return Err(Error::config(
                    "memory_space_export",
                    "evidence owner does not match projected memory-space identity",
                ));
            }
            let expected_claim =
                bm_core::memory::governed_evidence_source_ref_from_document(&owner)
                    .map_err(|error| Error::config("memory_space_export", format!("{error:?}")))?;
            let scope = scopes.entry(owner.mounted_subject_id.clone()).or_default();
            scope.owner_keys.push(owner.physical_key);
            scope.expected_claim_keys.push(expected_claim.physical_key);
        } else if doc.namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE {
            let claim = serde_json::from_value::<bm_core::memory::GovernedEvidenceSourceRef>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            if claim.memory_space_id != memory_space_id || claim.physical_key != doc.key {
                return Err(Error::config(
                    "memory_space_export",
                    "evidence source claim does not match projected memory-space identity",
                ));
            }
            scopes
                .entry(claim.mounted_subject_id)
                .or_default()
                .actual_claim_keys
                .push(claim.physical_key);
        } else if doc.namespace
            == store_internal::schema::GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
        {
            let manifest = serde_json::from_value::<
                store_internal::schema::GovernedEvidenceSourceClaimManifest,
            >(doc.value.clone())
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            if manifest.memory_space_id != memory_space_id || manifest.physical_key != doc.key {
                return Err(Error::config(
                    "memory_space_export",
                    "evidence claim manifest does not match projected memory-space identity",
                ));
            }
            let scope = scopes
                .entry(manifest.mounted_subject_id.clone())
                .or_default();
            if scope.manifest.replace(manifest).is_some() {
                return Err(Error::config(
                    "memory_space_export",
                    "duplicate evidence claim manifest for projected subject",
                ));
            }
        }
    }

    for (subject_id, scope) in scopes {
        let manifest = scope.manifest.as_ref().ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "evidence source claim scope manifest is missing",
            )
        })?;
        let mut owner_keys = scope.owner_keys;
        let mut expected_claim_keys = scope.expected_claim_keys;
        let mut actual_claim_keys = scope.actual_claim_keys;
        owner_keys.sort();
        expected_claim_keys.sort();
        actual_claim_keys.sort();
        if owner_keys != manifest.owner_keys
            || expected_claim_keys != manifest.claim_keys
            || actual_claim_keys != manifest.claim_keys
        {
            return Err(Error::config(
                "memory_space_export",
                "projected evidence owner/claim key index does not match typed manifest",
            ));
        }
        store_internal::schema::validate_governed_evidence_source_claim_scope_closure(
            Some(manifest),
            memory_space_id,
            &subject_id,
            manifest.owner_claim_bindings.clone(),
            max_scope_entries,
        )?;
    }
    Ok(())
}

fn archive_memory_space_scope(snapshot: &StoreSnapshot) -> Option<MemorySpaceProjectionScope> {
    match &snapshot.schema_manifest.projection_scope {
        store_internal::schema::StoreProjectionScope::MemorySpace {
            memory_space_id,
            physical_owning_scope,
            includes_private,
        } => Some(MemorySpaceProjectionScope {
            scope: match physical_owning_scope {
                store_internal::StorePhysicalOwningScope::Subject { mounted_subject_id } => {
                    MemoryArchiveScope::Subject {
                        memory_space_id: memory_space_id.clone(),
                        mounted_subject_id: mounted_subject_id.clone(),
                    }
                }
                store_internal::StorePhysicalOwningScope::SharedProgram => {
                    MemoryArchiveScope::SharedProgram {
                        memory_space_id: memory_space_id.clone(),
                    }
                }
            },
            private_material_policy: if *includes_private {
                MemorySpacePrivateMaterialPolicy::IncludePrivate
            } else {
                MemorySpacePrivateMaterialPolicy::ExcludePrivate
            },
        }),
        store_internal::schema::StoreProjectionScope::FullStore => None,
    }
}

fn ensure_archive_memory_space_identity(
    snapshot: &StoreSnapshot,
    expected_scope: &MemoryArchiveScope,
) -> Result<()> {
    match archive_memory_space_scope(snapshot) {
        Some(actual) if actual.scope == *expected_scope => Ok(()),
        Some(actual) => Err(Error::config(
            "memory_space_import",
            format!(
                "archive scope mismatch: archive={:?}, request={expected_scope:?}",
                actual.scope
            ),
        )),
        None => Err(Error::config(
            "memory_space_import",
            "archive is not a typed memory-space projection",
        )),
    }
}

fn ensure_archive_memory_space_identity_and_policy(
    snapshot: &StoreSnapshot,
    expected_scope: &MemoryArchiveScope,
    expected_policy: MemorySpacePrivateMaterialPolicy,
) -> Result<()> {
    ensure_archive_memory_space_identity(snapshot, expected_scope)?;
    let actual = archive_memory_space_scope(snapshot).ok_or_else(|| {
        Error::config(
            "memory_space_import",
            "archive is not a typed memory-space projection",
        )
    })?;
    if actual.private_material_policy != expected_policy {
        return Err(Error::config(
            "memory_space_import",
            format!(
                "archive private-material policy mismatch: archive={:?}, expected={expected_policy:?}",
                actual.private_material_policy
            ),
        ));
    }
    Ok(())
}

fn redact_private_snapshot_entries(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    max_scope_entries: usize,
    max_retained_long_term_revisions_per_owner: usize,
) -> Result<usize> {
    let before_entries = snapshot
        .json_docs
        .len()
        .saturating_add(snapshot.blobs.len())
        .saturating_add(snapshot.events.len());
    let governed_owners_before = governed_snapshot_owner_refs(snapshot)?;
    rebuild_projected_long_term_private_closure(
        snapshot,
        scope,
        max_scope_entries,
        max_retained_long_term_revisions_per_owner,
    )?;
    snapshot
        .json_docs
        .retain(|doc| !snapshot_doc_requires_private_export(doc));
    snapshot.json_docs.retain(|doc| {
        !matches!(
            doc.namespace.as_str(),
            store_internal::recall_index::CONVERSATION_RECALL_MANIFEST_NAMESPACE
                | store_internal::recall_index::CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE
                | store_internal::recall_index::CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE
        )
    });
    snapshot
        .blobs
        .retain(|blob| !is_private_snapshot_namespace(&blob.namespace));
    snapshot.events.retain(|event| {
        !is_private_snapshot_namespace(&event.plane)
            && !is_private_snapshot_key(event.record_key.as_str())
    });
    let governed_owners_after = governed_snapshot_owner_refs(snapshot)?;
    let governed_owner_removed = governed_owners_before != governed_owners_after;
    rebuild_projected_evidence_source_claim_closure(snapshot, scope, max_scope_entries)?;
    rebuild_projected_facet_closure(snapshot, scope, &governed_owners_after)?;
    if governed_owner_removed {
        rebuild_projected_graph_closure(snapshot, scope, &governed_owners_after)?;
        snapshot.events.retain(|event| {
            !is_governed_owner_or_derived_namespace(&event.plane)
                && !is_memory_graph_namespace(&event.plane)
        });
    }
    rebuild_disclosed_recall_manifest_closure(snapshot)?;
    let after_entries = snapshot
        .json_docs
        .len()
        .saturating_add(snapshot.blobs.len())
        .saturating_add(snapshot.events.len());
    Ok(before_entries.saturating_sub(after_entries))
}

fn rebuild_projected_long_term_private_closure(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    max_scope_entries: usize,
    max_retained_revisions_per_owner: usize,
) -> Result<()> {
    use bm_core::memory::{
        ControlEffectRef, LongTermMemoryControlAuditEvent, LongTermMemoryControlRevision,
        LongTermMemoryHeadManifest, LongTermMemoryTombstone, LongTermMemoryVersionMaterial,
        LongTermMemoryVersionScopeManifest, LongTermMemoryVersionTransitionBinding,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE, LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
    };
    use store_internal::schema::{
        control_plane_scope_manifest_key, ControlPlaneScopeEntry, ControlPlaneScopeManifest,
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
    };

    let materials = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE)
        .map(|doc| {
            serde_json::from_value::<LongTermMemoryVersionMaterial>(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut excluded_owners = materials
        .iter()
        .filter(|material| {
            !material.privacy_class.projection_content_allowed()
                || !material.governed_content.perception_sources.is_empty()
        })
        .map(|material| material.owner_ref.clone())
        .collect::<BTreeSet<_>>();
    if excluded_owners.is_empty() {
        return Ok(());
    }

    let control_revisions = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .map(|doc| {
            let revision =
                serde_json::from_value::<LongTermMemoryControlRevision>(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Ok((doc.key.clone(), revision))
        })
        .collect::<Result<Vec<_>>>()?;
    loop {
        let mut expanded = excluded_owners.clone();
        for (_, revision) in &control_revisions {
            let predecessor = &revision.transition.predecessor.owner_ref;
            let successor = revision
                .transition
                .successor
                .as_ref()
                .map(|successor| &successor.owner_ref);
            if excluded_owners.contains(predecessor)
                || successor.is_some_and(|successor| excluded_owners.contains(successor))
            {
                expanded.insert(predecessor.clone());
                if let Some(successor) = successor {
                    expanded.insert(successor.clone());
                }
            }
        }
        if expanded == excluded_owners {
            break;
        }
        excluded_owners = expanded;
    }

    let original_root = snapshot
        .json_docs
        .iter()
        .filter(|doc| {
            doc.namespace == store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
        })
        .map(|doc| {
            serde_json::from_value::<LongTermMemoryVersionScopeManifest>(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    if original_root.len() != 1 {
        return Err(Error::config(
            "memory_space_export",
            "private long-term owner closure requires exactly one typed source root",
        ));
    }
    let original_root = &original_root[0];
    if original_root.memory_space_id != scope.memory_space_id
        || original_root.factual_owner_id != scope.memory_space_id
    {
        return Err(Error::config(
            "memory_space_export",
            "long-term source root is outside the exact archive scope",
        ));
    }

    let mut removed_addresses = BTreeSet::new();
    for doc in &snapshot.json_docs {
        let remove = match doc.namespace.as_str() {
            store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE => {
                let material =
                    serde_json::from_value::<LongTermMemoryVersionMaterial>(doc.value.clone())
                        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                excluded_owners.contains(&material.owner_ref)
            }
            store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
                let head = serde_json::from_value::<LongTermMemoryHeadManifest>(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                excluded_owners.contains(&head.owner_ref)
            }
            LONG_TERM_CONTROL_REVISION_NAMESPACE => {
                let revision =
                    serde_json::from_value::<LongTermMemoryControlRevision>(doc.value.clone())
                        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                excluded_owners.contains(&revision.transition.predecessor.owner_ref)
                    || revision
                        .transition
                        .successor
                        .as_ref()
                        .is_some_and(|successor| excluded_owners.contains(&successor.owner_ref))
            }
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE => {
                let tombstone =
                    serde_json::from_value::<LongTermMemoryTombstone>(doc.value.clone())
                        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                excluded_owners
                    .iter()
                    .any(|owner| owner.owner_id == tombstone.record_id)
            }
            LONG_TERM_CONTROL_AUDIT_NAMESPACE => {
                let audit =
                    serde_json::from_value::<LongTermMemoryControlAuditEvent>(doc.value.clone())
                        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                audit.effects.iter().any(|effect| match effect {
                    ControlEffectRef::Revision { transition, .. } => {
                        excluded_owners.contains(&transition.predecessor.owner_ref)
                            || transition.successor.as_ref().is_some_and(|successor| {
                                excluded_owners.contains(&successor.owner_ref)
                            })
                    }
                    ControlEffectRef::Tombstone { record_id, .. } => excluded_owners
                        .iter()
                        .any(|owner| owner.owner_id == *record_id),
                    ControlEffectRef::Policy { .. } => false,
                })
            }
            _ => false,
        };
        if remove {
            removed_addresses.insert((doc.namespace.clone(), doc.key.clone()));
        }
    }
    snapshot
        .json_docs
        .retain(|doc| !removed_addresses.contains(&(doc.namespace.clone(), doc.key.clone())));
    snapshot.events.retain(|event| {
        !removed_addresses.contains(&(event.plane.clone(), event.record_key.clone()))
    });

    let heads = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE)
        .map(|doc| {
            serde_json::from_value::<LongTermMemoryHeadManifest>(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    let materials = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE)
        .map(|doc| {
            serde_json::from_value::<LongTermMemoryVersionMaterial>(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    let retained_control_revisions = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .map(|doc| {
            serde_json::from_value::<LongTermMemoryControlRevision>(doc.value.clone())
                .map(|revision| (doc.key.clone(), revision))
                .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let mut transitions = Vec::new();
    let mut transition_bindings = Vec::new();
    for binding in &original_root.transition_bindings {
        if excluded_owners.contains(&binding.predecessor.owner_ref) {
            continue;
        }
        let revision = retained_control_revisions
            .get(&binding.control_revision_physical_key)
            .ok_or_else(|| {
                Error::config(
                    "memory_space_export",
                    "retained long-term transition is missing its typed control revision",
                )
            })?;
        if revision.transition.predecessor != binding.predecessor
            || revision.content_digest != binding.control_revision_content_digest
        {
            return Err(Error::config(
                "memory_space_export",
                "retained long-term transition binding differs from its control revision",
            ));
        }
        transitions.push(revision.transition.clone());
        transition_bindings.push(LongTermMemoryVersionTransitionBinding::new(
            binding.predecessor.clone(),
            binding.control_revision_physical_key.clone(),
            binding.control_revision_content_digest.clone(),
        )?);
    }
    snapshot.json_docs.retain(|doc| {
        doc.namespace != store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
    });
    if !heads.is_empty() || !materials.is_empty() || !transitions.is_empty() {
        let root = LongTermMemoryVersionScopeManifest::build(
            &scope.memory_space_id,
            &scope.memory_space_id,
            original_root.manifest_revision,
            &heads,
            &materials,
            &transitions,
            &transition_bindings,
            max_retained_revisions_per_owner,
        )
        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
        push_projected_json(
            snapshot,
            store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &root.physical_key.clone(),
            root,
        )?;
    }

    let control_manifest_key =
        control_plane_scope_manifest_key(&scope.memory_space_id, &scope.memory_space_id)?;
    let original_control_manifest = snapshot
        .json_docs
        .iter()
        .find(|doc| {
            doc.namespace == CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE
                && doc.key == control_manifest_key
        })
        .map(|doc| {
            serde_json::from_value::<ControlPlaneScopeManifest>(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .transpose()?;
    snapshot.json_docs.retain(|doc| {
        !(doc.namespace == CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE
            && doc.key == control_manifest_key)
    });
    let control_namespaces = BTreeSet::from([
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    ]);
    let control_entries = snapshot
        .json_docs
        .iter()
        .filter(|doc| control_namespaces.contains(doc.namespace.as_str()))
        .map(|doc| ControlPlaneScopeEntry::from_json(&doc.namespace, &doc.key, &doc.value))
        .collect::<Result<Vec<_>>>()?;
    if !control_entries.is_empty() {
        let revision = original_control_manifest
            .as_ref()
            .ok_or_else(|| {
                Error::config(
                    "memory_space_export",
                    "retained control documents require their typed source manifest",
                )
            })?
            .revision;
        let manifest = ControlPlaneScopeManifest::build(
            revision,
            &scope.memory_space_id,
            &scope.memory_space_id,
            control_entries,
            max_scope_entries,
        )?;
        push_projected_json(
            snapshot,
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
            &manifest.physical_key.clone(),
            manifest,
        )?;
    }
    Ok(())
}

fn rebuild_disclosed_recall_manifest_closure(snapshot: &mut StoreSnapshot) -> Result<()> {
    use sha2::{Digest, Sha256};
    use store_internal::recall_index::{
        decode_typed_recall_index, ActiveTaskRunByChatIndex, ArchiveRecallManifest,
        ContinuityCapsuleScopeIndex, ConversationRecallManifest, ConversationTranscriptAuxManifest,
        ConversationTranscriptPageIndex, RecallIndexAddress, RecallIndexAddressKind,
        TaskLearningByChatIndex, ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
        ARCHIVE_RECALL_MANIFEST_NAMESPACE, CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE,
        CONVERSATION_RECALL_MANIFEST_NAMESPACE, CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE, TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
    };
    use store_internal::schema::{RecallOwnerScopeBinding, RECALL_OWNER_SCOPE_BINDING_NAMESPACE};

    let json_values = snapshot
        .json_docs
        .iter()
        .map(|doc| ((doc.namespace.clone(), doc.key.clone()), doc.value.clone()))
        .collect::<BTreeMap<_, _>>();
    let blob_values = snapshot
        .blobs
        .iter()
        .map(|blob| {
            (
                (blob.namespace.clone(), blob.key.clone()),
                blob.value.clone(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let disclosed_entries = |entries: &[RecallIndexAddress]| -> Result<Vec<RecallIndexAddress>> {
        let mut rebuilt = Vec::with_capacity(entries.len());
        for entry in entries {
            let disclosed = match entry.kind {
                RecallIndexAddressKind::Json => json_values
                    .get(&(entry.namespace.clone(), entry.key.clone()))
                    .map(|value| {
                        RecallIndexAddress::json(
                            &entry.namespace,
                            &entry.key,
                            entry.revision,
                            entry.updated_at,
                            value,
                        )
                    }),
                RecallIndexAddressKind::Blob => blob_values
                    .get(&(entry.namespace.clone(), entry.key.clone()))
                    .map(|value| {
                        RecallIndexAddress::blob(
                            &entry.namespace,
                            &entry.key,
                            entry.revision,
                            entry.updated_at,
                            value,
                        )
                    }),
            };
            if let Some(disclosed) = disclosed {
                rebuilt.push(disclosed?);
            }
        }
        Ok(rebuilt)
    };

    for doc in &mut snapshot.json_docs {
        doc.value = match doc.namespace.as_str() {
            CONVERSATION_RECALL_MANIFEST_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ConversationRecallManifest>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                serde_json::to_value(ConversationRecallManifest::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.mounted_subject_id,
                    &manifest.channel_id,
                    &manifest.conversation_id,
                    manifest.turn_count,
                    manifest.last_sequence,
                )?)
            }
            CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ConversationTranscriptPageIndex>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                serde_json::to_value(ConversationTranscriptPageIndex::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.mounted_subject_id,
                    &manifest.channel_id,
                    &manifest.conversation_id,
                    &manifest.page_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ConversationTranscriptAuxManifest>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                serde_json::to_value(ConversationTranscriptAuxManifest::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.mounted_subject_id,
                    &manifest.channel_id,
                    &manifest.conversation_id,
                    &manifest.turn_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            ARCHIVE_RECALL_MANIFEST_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ArchiveRecallManifest>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                serde_json::to_value(ArchiveRecallManifest::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.mounted_subject_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ContinuityCapsuleScopeIndex>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                serde_json::to_value(ContinuityCapsuleScopeIndex::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.scope_kind,
                    &manifest.scope_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ActiveTaskRunByChatIndex>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                serde_json::to_value(ActiveTaskRunByChatIndex::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.channel_id,
                    &manifest.chat_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE => {
                let manifest = decode_typed_recall_index::<TaskLearningByChatIndex>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                serde_json::to_value(TaskLearningByChatIndex::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.channel_id,
                    &manifest.chat_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            _ => continue,
        }
        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
    }
    // Manifest entries and their exact scope bindings certify the same disclosed
    // bytes. Rebuilding only the entries would leave the original raw digest in
    // the binding and correctly fail immutable read/import closure validation.
    let mut removed_bindings = BTreeSet::new();
    for doc in &mut snapshot.json_docs {
        if doc.namespace != RECALL_OWNER_SCOPE_BINDING_NAMESPACE {
            continue;
        }
        let binding: RecallOwnerScopeBinding = serde_json::from_value(doc.value.clone())
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
        binding.validate()?;
        let address = (binding.owner_namespace.clone(), binding.owner_key.clone());
        let bytes = match binding.owner_kind.as_str() {
            "json" => json_values
                .get(&address)
                .map(serde_json::to_vec)
                .transpose()
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?,
            "blob" => blob_values.get(&address).cloned(),
            _ => {
                return Err(Error::config(
                    "memory_space_export",
                    "unknown disclosed recall owner kind",
                ))
            }
        };
        let Some(bytes) = bytes else {
            removed_bindings.insert(doc.key.clone());
            continue;
        };
        let disclosed = RecallOwnerScopeBinding::build(
            &binding.memory_space_id,
            &binding.mounted_subject_id,
            &binding.owner_kind,
            &binding.owner_namespace,
            &binding.owner_key,
            &format!("sha256:{:x}", Sha256::digest(bytes)),
        )?;
        doc.value = serde_json::to_value(disclosed)
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
    }
    snapshot.json_docs.retain(|doc| {
        doc.namespace != RECALL_OWNER_SCOPE_BINDING_NAMESPACE
            || !removed_bindings.contains(&doc.key)
    });
    Ok(())
}

fn governed_snapshot_owner_refs(
    snapshot: &StoreSnapshot,
) -> Result<BTreeSet<bm_core::memory::GovernedMemoryOwnerRef>> {
    let mut owners = BTreeSet::new();
    for doc in &snapshot.json_docs {
        let owner_ref = if doc.namespace
            == store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE
        {
            let owner = serde_json::from_value::<bm_core::memory::LongTermMemoryVersionMaterial>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Some(owner.owner_ref)
        } else if doc.namespace == store_internal::schema::RUNTIME_SKILL_RECORD_NAMESPACE {
            let owner = serde_json::from_value::<bm_core::skills::RuntimeSkillOwnerRecord>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Some(owner.owner_ref)
        } else if doc.namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
            let owner = serde_json::from_value::<bm_core::memory::GovernedEvidenceDocument>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Some(bm_core::memory::GovernedMemoryOwnerRef::new(
                bm_core::memory::GovernedMemoryOwnerPlane::EvidenceDocument,
                owner.document_id,
            ))
        } else {
            None
        };
        if let Some(owner_ref) = owner_ref {
            owners.insert(owner_ref);
        }
    }
    Ok(owners)
}

fn rebuild_projected_evidence_source_claim_closure(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    max_scope_entries: usize,
) -> Result<()> {
    let owners = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)
        .map(|doc| {
            serde_json::from_value::<bm_core::memory::GovernedEvidenceDocument>(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut claims = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE)
        .map(|doc| {
            let claim = serde_json::from_value::<bm_core::memory::GovernedEvidenceSourceRef>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            if claim.physical_key != doc.key {
                return Err(Error::config(
                    "memory_space_export",
                    "evidence source claim physical key mismatch",
                ));
            }
            Ok((claim.physical_key.clone(), claim))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let mut retained_claims = Vec::with_capacity(owners.len());
    let mut bindings = Vec::with_capacity(owners.len());
    for owner in &owners {
        if owner.memory_space_id != scope.memory_space_id
            || owner.mounted_subject_id != scope.mounted_subject_id
        {
            return Err(Error::config(
                "memory_space_export",
                "retained evidence owner is outside the projected scope",
            ));
        }
        let expected = bm_core::memory::governed_evidence_source_ref_from_document(owner)
            .map_err(|error| Error::config("memory_space_export", format!("{error:?}")))?;
        let claim = claims.remove(&expected.physical_key).ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "retained evidence owner is missing its exact source claim",
            )
        })?;
        bm_core::memory::validate_governed_evidence_source_ref(owner, &claim)
            .map_err(|error| Error::config("memory_space_export", format!("{error:?}")))?;
        bindings.push(
            store_internal::GovernedEvidenceOwnerClaimBinding::from_document_claim(owner, &claim)?,
        );
        retained_claims.push(claim);
    }

    snapshot.json_docs.retain(|doc| {
        doc.namespace != GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
            && doc.namespace != GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
    });
    for claim in retained_claims {
        snapshot.json_docs.push(StoreSnapshotJsonDoc {
            namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
            key: claim.physical_key.clone(),
            value: serde_json::to_value(claim)
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?,
        });
    }
    if !owners.is_empty() {
        let manifest = store_internal::GovernedEvidenceSourceClaimManifest::build(
            &scope.memory_space_id,
            &scope.mounted_subject_id,
            bindings,
            max_scope_entries,
        )?;
        snapshot.json_docs.push(StoreSnapshotJsonDoc {
            namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            key: manifest.physical_key.clone(),
            value: serde_json::to_value(manifest)
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?,
        });
    }
    Ok(())
}

fn rebuild_projected_facet_closure(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    retained_owners: &BTreeSet<bm_core::memory::GovernedMemoryOwnerRef>,
) -> Result<()> {
    let facet_scope_id = |owner_plane: bm_core::memory::GovernedMemoryOwnerPlane| match owner_plane
    {
        bm_core::memory::GovernedMemoryOwnerPlane::LongTerm => Ok(scope.memory_space_id.as_str()),
        bm_core::memory::GovernedMemoryOwnerPlane::EvidenceDocument => {
            Ok(scope.mounted_subject_id.as_str())
        }
        _ => Err(Error::config(
            "memory_space_export",
            "projected facet owner uses an unsupported owner plane",
        )),
    };
    let mut owner_versions =
        BTreeMap::<String, Vec<bm_core::memory::MemoryFacetOwnerVersion>>::new();
    let mut posting_revisions =
        BTreeMap::<String, Vec<bm_core::memory::MemoryFacetPostingRevision>>::new();
    let mut rebuilt = Vec::with_capacity(snapshot.json_docs.len());
    let mut manifest_docs = BTreeMap::<String, StoreSnapshotJsonDoc>::new();

    for mut doc in snapshot.json_docs.drain(..) {
        match doc.namespace.as_str() {
            bm_core::memory::MEMORY_FACET_INDEX_NAMESPACE => {
                let facet = serde_json::from_value::<bm_core::memory::MemoryFacetIndexDoc>(
                    doc.value.clone(),
                )
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                if retained_owners.contains(&facet.owner_ref) {
                    let facet_scope_id = facet_scope_id(facet.owner_ref.owner_plane)?;
                    if !facet
                        .subject_ids
                        .iter()
                        .any(|subject| subject == facet_scope_id)
                    {
                        return Err(Error::config(
                            "memory_space_export",
                            "facet owner differs from its canonical projected owner lane",
                        ));
                    }
                    owner_versions
                        .entry(facet_scope_id.to_string())
                        .or_default()
                        .push(bm_core::memory::MemoryFacetOwnerVersion {
                            owner_ref: facet.owner_ref.clone(),
                            owner_revision: facet.owner_revision,
                            facet_index_revision: facet.facet_index_revision,
                        });
                    rebuilt.push(doc);
                }
            }
            bm_core::memory::MEMORY_FACET_POSTING_NAMESPACE => {
                if doc.value.get("posting_revisions").is_some() {
                    let manifest = serde_json::from_value::<
                        bm_core::memory::MemoryFacetIndexManifest,
                    >(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                    let expected_key = bm_core::memory::memory_facet_manifest_key(
                        &scope.memory_space_id,
                        &manifest.subject_id,
                    )
                    .map_err(|error| Error::config("memory_space_export", format!("{error:?}")))?;
                    if manifest.memory_space_id != scope.memory_space_id
                        || (manifest.subject_id != scope.memory_space_id
                            && manifest.subject_id != scope.mounted_subject_id)
                        || doc.key != expected_key
                    {
                        return Err(Error::config(
                            "memory_space_export",
                            "facet manifest is outside the exact archive scope",
                        ));
                    }
                    if manifest_docs.insert(manifest.subject_id, doc).is_some() {
                        return Err(Error::config(
                            "memory_space_export",
                            "projected facet closure contains a duplicate owner-lane manifest",
                        ));
                    }
                    continue;
                }
                let mut posting = serde_json::from_value::<bm_core::memory::MemoryFacetPostingDoc>(
                    doc.value.clone(),
                )
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                posting
                    .owner_versions
                    .retain(|version| retained_owners.contains(&version.owner_ref));
                if !posting.owner_versions.is_empty() {
                    for owner in &posting.owner_versions {
                        if facet_scope_id(owner.owner_ref.owner_plane)? != posting.subject_id {
                            return Err(Error::config(
                                "memory_space_export",
                                "facet posting mixes canonical owner lanes",
                            ));
                        }
                    }
                    posting.owner_versions.sort();
                    doc.value = serde_json::to_value(&posting)
                        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                    posting_revisions
                        .entry(posting.subject_id)
                        .or_default()
                        .push(bm_core::memory::MemoryFacetPostingRevision {
                            posting_key: posting.posting_key,
                            revision: posting.revision,
                        });
                    rebuilt.push(doc);
                }
            }
            _ => rebuilt.push(doc),
        }
    }

    for (facet_scope_id, mut owner_versions) in owner_versions {
        owner_versions.sort();
        let mut posting_revisions = posting_revisions
            .remove(&facet_scope_id)
            .unwrap_or_default();
        posting_revisions.sort();
        let mut manifest_doc = manifest_docs.remove(&facet_scope_id).ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "retained governed owners require their exact owner-lane facet manifest",
            )
        })?;
        let mut manifest = serde_json::from_value::<bm_core::memory::MemoryFacetIndexManifest>(
            manifest_doc.value.clone(),
        )
        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
        manifest.owner_versions = owner_versions;
        manifest.posting_revisions = posting_revisions;
        manifest.owner_doc_count = manifest.owner_versions.len();
        manifest.posting_doc_count = manifest.posting_revisions.len();
        manifest_doc.value = serde_json::to_value(manifest)
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
        rebuilt.push(manifest_doc);
    }
    snapshot.json_docs = rebuilt;
    Ok(())
}

fn rebuild_projected_graph_closure(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    retained_owners: &BTreeSet<bm_core::memory::GovernedMemoryOwnerRef>,
) -> Result<()> {
    let graph_docs = snapshot
        .json_docs
        .iter()
        .filter(|doc| is_memory_graph_namespace(&doc.namespace))
        .collect::<Vec<_>>();
    if graph_docs.is_empty() {
        return Ok(());
    }
    let manifests = graph_docs
        .iter()
        .filter(|doc| doc.namespace == bm_core::memory::MEMORY_GRAPH_MANIFEST_NAMESPACE)
        .map(|doc| {
            serde_json::from_value::<bm_core::memory::MemoryGraphScopeManifest>(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    if manifests.len() != 1 {
        return Err(Error::config(
            "memory_space_export",
            "projected graph closure requires exactly one scope manifest",
        ));
    }
    let manifest = &manifests[0];
    if manifest.memory_space_id != scope.memory_space_id
        || manifest.mounted_subject_id != scope.mounted_subject_id
    {
        return Err(Error::config(
            "memory_space_export",
            "projected graph manifest is outside the requested scope",
        ));
    }

    let memberships = graph_docs
        .iter()
        .filter(|doc| doc.namespace == bm_core::memory::MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE)
        .map(|doc| {
            serde_json::from_value::<bm_core::memory::MemoryGraphNodeMembership>(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|membership| retained_owners.contains(&membership.owner_ref))
        .collect::<Vec<_>>();
    if memberships.is_empty() {
        snapshot
            .json_docs
            .retain(|doc| !is_memory_graph_namespace(&doc.namespace));
        return Ok(());
    }
    let retained_node_ids = memberships
        .iter()
        .map(|membership| membership.node_id.clone())
        .collect::<BTreeSet<_>>();
    let nodes_by_id = graph_docs
        .iter()
        .filter(|doc| doc.namespace == bm_core::memory::MEMORY_GRAPH_NODE_NAMESPACE)
        .map(|doc| {
            let node =
                serde_json::from_value::<bm_core::memory::MemoryGraphNode>(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Ok((node.node_id.clone(), node))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let nodes = retained_node_ids
        .iter()
        .map(|node_id| {
            nodes_by_id.get(node_id).cloned().ok_or_else(|| {
                Error::config(
                    "memory_space_export",
                    "retained graph node membership is missing its document",
                )
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let edges = graph_docs
        .iter()
        .filter(|doc| doc.namespace == bm_core::memory::MEMORY_GRAPH_EDGE_NAMESPACE)
        .map(|doc| {
            serde_json::from_value::<bm_core::memory::MemoryGraphEdge>(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|edge| {
            retained_node_ids.contains(&edge.from_node_id)
                && retained_node_ids.contains(&edge.to_node_id)
        })
        .collect::<Vec<_>>();
    let required_backlink_sources = nodes
        .iter()
        .flat_map(|node| node.evidence_refs.iter().cloned())
        .chain(
            edges
                .iter()
                .flat_map(|edge| edge.evidence_refs.iter().cloned()),
        )
        .collect::<BTreeSet<_>>();
    let backlinks_by_source = graph_docs
        .iter()
        .filter(|doc| doc.namespace == bm_core::memory::MEMORY_GRAPH_BACKLINK_NAMESPACE)
        .map(|doc| {
            let backlink =
                serde_json::from_value::<bm_core::memory::EvidenceBacklink>(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Ok((backlink.source_id.clone(), backlink))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let backlinks = required_backlink_sources
        .iter()
        .map(|source_id| {
            backlinks_by_source.get(source_id).cloned().ok_or_else(|| {
                Error::config(
                    "memory_space_export",
                    "retained graph evidence is missing its backlink",
                )
            })
        })
        .collect::<Result<Vec<_>>>()?;

    let owner_revisions = governed_snapshot_owner_revisions(snapshot)?;
    let owner_bindings = memberships
        .iter()
        .map(|membership| {
            let owner_revision = owner_revisions
                .get(&membership.owner_ref)
                .copied()
                .ok_or_else(|| {
                    Error::config(
                        "memory_space_export",
                        "retained graph membership owner is missing",
                    )
                })?;
            Ok(bm_core::memory::MemoryGraphOwnerBinding {
                node_id: membership.node_id.clone(),
                owner_ref: membership.owner_ref.clone(),
                owner_revision,
                visible: true,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let persistence = bm_core::memory::build_memory_graph_persistence_plan(
        scope.memory_space_id.clone(),
        scope.mounted_subject_id.clone(),
        manifest.manifest_generation,
        nodes.clone(),
        edges.clone(),
        backlinks.clone(),
        owner_bindings,
    );
    if !persistence.accepted {
        return Err(Error::config(
            "memory_space_export",
            format!(
                "projected graph closure rebuild failed: {}",
                persistence.failures.join(",")
            ),
        ));
    }

    snapshot
        .json_docs
        .retain(|doc| !is_memory_graph_namespace(&doc.namespace));
    append_projected_graph_closure(snapshot, nodes, edges, backlinks, persistence)?;
    Ok(())
}

fn governed_snapshot_owner_revisions(
    snapshot: &StoreSnapshot,
) -> Result<BTreeMap<bm_core::memory::GovernedMemoryOwnerRef, u64>> {
    let mut revisions = BTreeMap::new();
    for doc in &snapshot.json_docs {
        let owner = if doc.namespace == "long_term" {
            let owner =
                serde_json::from_value::<bm_core::memory::LongTermMemoryEntry>(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Some((
                bm_core::memory::GovernedMemoryOwnerRef::new(
                    bm_core::memory::GovernedMemoryOwnerPlane::LongTerm,
                    owner.id,
                ),
                owner.owner_revision,
            ))
        } else if doc.namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
            let owner = serde_json::from_value::<bm_core::memory::GovernedEvidenceDocument>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Some((
                bm_core::memory::GovernedMemoryOwnerRef::new(
                    bm_core::memory::GovernedMemoryOwnerPlane::EvidenceDocument,
                    owner.document_id,
                ),
                owner.owner_revision,
            ))
        } else {
            None
        };
        if let Some((owner_ref, revision)) = owner {
            if revisions.insert(owner_ref, revision).is_some() {
                return Err(Error::config(
                    "memory_space_export",
                    "duplicate governed owner in projected snapshot",
                ));
            }
        }
    }
    Ok(revisions)
}

fn append_projected_graph_closure(
    snapshot: &mut StoreSnapshot,
    nodes: Vec<bm_core::memory::MemoryGraphNode>,
    edges: Vec<bm_core::memory::MemoryGraphEdge>,
    backlinks: Vec<bm_core::memory::EvidenceBacklink>,
    persistence: bm_core::memory::MemoryGraphPersistencePlan,
) -> Result<()> {
    let node_memberships = persistence
        .node_memberships
        .iter()
        .map(|membership| (membership.node_id.clone(), membership))
        .collect::<BTreeMap<_, _>>();
    let edge_memberships = persistence
        .edge_memberships
        .iter()
        .map(|membership| (membership.edge_id.clone(), membership))
        .collect::<BTreeMap<_, _>>();
    let backlink_memberships = persistence
        .backlink_memberships
        .iter()
        .map(|membership| (membership.backlink_key.clone(), membership))
        .collect::<BTreeMap<_, _>>();
    for node in nodes {
        let membership = node_memberships.get(&node.node_id).ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "rebuilt graph node membership is missing",
            )
        })?;
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_NODE_NAMESPACE,
            &membership.document_key,
            node,
        )?;
    }
    for edge in edges {
        let membership = edge_memberships.get(&edge.edge_id).ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "rebuilt graph edge membership is missing",
            )
        })?;
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_EDGE_NAMESPACE,
            &membership.document_key,
            edge,
        )?;
    }
    for backlink in backlinks {
        let backlink_key =
            bm_core::memory::memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id);
        let membership = backlink_memberships.get(&backlink_key).ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "rebuilt graph backlink membership is missing",
            )
        })?;
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_BACKLINK_NAMESPACE,
            &membership.document_key,
            backlink,
        )?;
    }
    for membership in persistence.node_memberships {
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            &membership.membership_key.clone(),
            membership,
        )?;
    }
    for membership in persistence.edge_memberships {
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            &membership.membership_key.clone(),
            membership,
        )?;
    }
    for membership in persistence.backlink_memberships {
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            &membership.membership_key.clone(),
            membership,
        )?;
    }
    for index in persistence.recall_indexes {
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_INDEX_NAMESPACE,
            &index.index_key.clone(),
            index,
        )?;
    }
    let revision = persistence
        .revision
        .ok_or_else(|| Error::config("memory_space_export", "rebuilt graph revision is missing"))?;
    push_projected_json(
        snapshot,
        bm_core::memory::MEMORY_GRAPH_REVISION_NAMESPACE,
        &revision.revision_key.clone(),
        revision,
    )?;
    let manifest = persistence
        .scope_manifest
        .ok_or_else(|| Error::config("memory_space_export", "rebuilt graph manifest is missing"))?;
    let manifest_key = bm_core::memory::memory_graph_scope_manifest_key(
        &manifest.memory_space_id,
        &manifest.mounted_subject_id,
    );
    push_projected_json(
        snapshot,
        bm_core::memory::MEMORY_GRAPH_MANIFEST_NAMESPACE,
        &manifest_key,
        manifest,
    )?;
    snapshot.json_docs.sort_by(|left, right| {
        left.namespace
            .cmp(&right.namespace)
            .then_with(|| left.key.cmp(&right.key))
    });
    Ok(())
}

fn push_projected_json(
    snapshot: &mut StoreSnapshot,
    namespace: &str,
    key: &str,
    value: impl serde::Serialize,
) -> Result<()> {
    snapshot.json_docs.push(StoreSnapshotJsonDoc {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value: serde_json::to_value(value)
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?,
    });
    Ok(())
}

fn is_memory_graph_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        bm_core::memory::MEMORY_GRAPH_MANIFEST_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_REVISION_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_INDEX_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_NODE_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_EDGE_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_BACKLINK_NAMESPACE
    )
}

fn is_governed_owner_or_derived_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        "long_term"
            | GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
            | GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
            | GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
            | bm_core::memory::MEMORY_FACET_INDEX_NAMESPACE
            | bm_core::memory::MEMORY_FACET_POSTING_NAMESPACE
    )
}

fn count_private_snapshot_entries(snapshot: &StoreSnapshot) -> usize {
    snapshot
        .json_docs
        .iter()
        .filter(|doc| snapshot_doc_requires_private_export(doc))
        .count()
        + snapshot
            .blobs
            .iter()
            .filter(|blob| is_private_snapshot_namespace(&blob.namespace))
            .count()
        + snapshot
            .events
            .iter()
            .filter(|event| {
                is_private_snapshot_namespace(&event.plane)
                    || is_private_snapshot_key(event.record_key.as_str())
            })
            .count()
}

fn snapshot_doc_requires_private_export(doc: &StoreSnapshotJsonDoc) -> bool {
    match doc.namespace.as_str() {
        store_internal::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
            serde_json::from_value::<bm_core::skills::AgentToolExperienceRevisionMaterialV4>(
                doc.value.clone(),
            )
            .map(|owner| !owner.privacy_class.projection_content_allowed())
            .unwrap_or(true)
        }
        store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE => serde_json::from_value::<
            bm_core::memory::LongTermMemoryVersionMaterial,
        >(doc.value.clone())
        .map(|owner| !owner.privacy_class.projection_content_allowed())
        .unwrap_or(true),
        store_internal::schema::RUNTIME_SKILL_RECORD_NAMESPACE => {
            serde_json::from_value::<bm_core::skills::RuntimeSkillOwnerRecord>(doc.value.clone())
                .map(|owner| !owner.privacy_class.projection_content_allowed())
                .unwrap_or(true)
        }
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
            serde_json::from_value::<bm_core::memory::GovernedEvidenceDocument>(doc.value.clone())
                .map(|document| !document.privacy.projection_content_allowed())
                .unwrap_or(true)
        }
        bm_core::memory::MEMORY_FACET_INDEX_NAMESPACE => {
            serde_json::from_value::<bm_core::memory::MemoryFacetIndexDoc>(doc.value.clone())
                .map(|facet| !facet.privacy.projection_content_allowed())
                .unwrap_or(true)
        }
        GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
        | GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
        | store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE
        | store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
        | store_internal::schema::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
        | bm_core::memory::MEMORY_FACET_POSTING_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_MANIFEST_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_REVISION_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_INDEX_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_NODE_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_EDGE_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_BACKLINK_NAMESPACE => false,
        _ => snapshot_json_requires_private_export(&doc.namespace, &doc.value),
    }
}

fn is_private_snapshot_namespace(namespace: &str) -> bool {
    snapshot_namespace_requires_private_export(namespace)
}

fn is_private_snapshot_key(key: &str) -> bool {
    snapshot_key_requires_private_export(key)
}

#[cfg(test)]
mod p7_6_memory_space_projection_tests {
    use super::*;

    #[test]
    fn public_archive_boundary_rejects_raw_observation_and_preserves_chat_when_disclosed() {
        use bm_core::memory::{
            CanonicalTurnDelta, ConversationKey, ConversationScope, MemoryTurnDeliveryStatus,
            MemoryTurnProtocol, MemoryTurnSource, ToolObservationDigest, TranscriptInputMessage,
            TranscriptTurnRecord,
        };
        let key = ConversationKey::new("space-a", "sdk", "conversation-a").unwrap();
        let record = TranscriptTurnRecord::from_delta(
            &key,
            1,
            &CanonicalTurnDelta {
                turn_id: "turn-a".into(),
                conversation: ConversationScope {
                    channel: "sdk".into(),
                    chat_id: "chat-a".into(),
                    conversation_id: Some("conversation-a".into()),
                },
                subject: "agent-a".into(),
                delivery_status: MemoryTurnDeliveryStatus::UserOnly,
                source: MemoryTurnSource {
                    ingress: bm_core::memory::IngressKind::User,
                    channel: "sdk".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::OllamaChat,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user("CHAT_POSITIVE")],
                assistant_messages: Vec::new(),
                tool_observations: vec![ToolObservationDigest {
                    observation_id: "RAW_OBSERVATION_ID".into(),
                    call_id: "RAW_CALL_ID".into(),
                    tool_name: "tool-a".into(),
                    summary: "RAW_TOOL_OUTPUT".into(),
                    external_content: false,
                }],
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            Vec::new(),
            100,
        )
        .unwrap();
        let mut snapshot = snapshot_with_docs();
        snapshot.json_docs = vec![StoreSnapshotJsonDoc {
            namespace: "conversation_transcript".into(),
            key: "synthetic-transcript".into(),
            value: serde_json::to_value(record).unwrap(),
        }];
        assert!(validate_public_procedural_archive_boundary(&snapshot).is_err());
        assert_eq!(
            redact_procedural_archive_evidence(&mut snapshot).unwrap(),
            1
        );
        validate_public_procedural_archive_boundary(&snapshot).unwrap();
        let encoded = serde_json::to_string(&snapshot.json_docs).unwrap();
        assert!(encoded.contains("CHAT_POSITIVE"));
        assert!(!encoded.contains("RAW_TOOL_OUTPUT"));
        assert!(!encoded.contains("RAW_OBSERVATION_ID"));
    }

    #[test]
    fn public_archive_boundary_rejects_worker_state_even_without_raw_transcript() {
        let mut snapshot = snapshot_with_docs();
        snapshot.json_docs = vec![StoreSnapshotJsonDoc {
            namespace: store_internal::schema::PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.into(),
            key: "protected-worker-state".into(),
            value: serde_json::json!({}),
        }];
        assert!(validate_public_procedural_archive_boundary(&snapshot).is_err());
    }

    fn scope(space: &str, subject: &str) -> MemorySpaceScope {
        MemorySpaceScope {
            memory_space_id: space.to_string(),
            mounted_subject_id: subject.to_string(),
        }
    }

    fn projection_capacity() -> StoreCapacityBudget {
        let mut capacity = StoreCapacityBudget::full();
        capacity.kv_max_entries = 64;
        capacity
    }

    fn snapshot_with_docs() -> StoreSnapshot {
        StoreSnapshot::new(
            StoreSchemaManifest::new(
                StoreBackendKind::InMemory,
                ProfileId::DesktopMacosEmbeddedSdk,
                1,
            ),
            vec![
                StoreSnapshotJsonDoc {
                    namespace: "turn_ledger".to_string(),
                    key: "space-a-turn".to_string(),
                    value: serde_json::json!({
                        "memory_space_id": "space:a",
                        "subject_id": "subject:a",
                        "body": "space a"
                    }),
                },
                StoreSnapshotJsonDoc {
                    namespace: "turn_ledger".to_string(),
                    key: "space-b-turn".to_string(),
                    value: serde_json::json!({
                        "memory_space_id": "space:b",
                        "subject_id": "subject:b",
                        "body": "space b"
                    }),
                },
                StoreSnapshotJsonDoc {
                    namespace: "conversation_transcript".to_string(),
                    key: "space-a-private-transcript".to_string(),
                    value: serde_json::json!({
                        "memory_space_id": "space:a",
                        "subject_id": "subject:a",
                        "source_locator": "raw://must-not-leak",
                        "body": "raw evidence"
                    }),
                },
                StoreSnapshotJsonDoc {
                    namespace: "session".to_string(),
                    key: "unowned".to_string(),
                    value: serde_json::json!({"content": "legacy unowned"}),
                },
            ],
            vec![StoreSnapshotBlob {
                namespace: "memory".to_string(),
                key: "unowned-blob".to_string(),
                value: b"raw".to_vec(),
            }],
            Vec::new(),
        )
    }

    #[test]
    fn memory_space_projection_rejects_unowned_records_and_keeps_typed_owned_records() {
        let mut snapshot = snapshot_with_docs();
        let source_scope = scope("space:a", "subject:a");
        assert!(
            project_memory_space_snapshot(
                &mut snapshot,
                &source_scope,
                false,
                false,
                projection_capacity(),
                8,
            )
            .is_err(),
            "backend projection must fail closed instead of passing a mixed-scope snapshot"
        );
        let mut snapshot = snapshot_with_docs();
        snapshot.json_docs.retain(|doc| doc.key == "space-a-turn");
        let redactions = project_memory_space_snapshot(
            &mut snapshot,
            &source_scope,
            false,
            false,
            projection_capacity(),
            8,
        )
        .unwrap();

        assert_eq!(redactions, 0);
        assert_eq!(snapshot.json_docs.len(), 1);
        assert_eq!(snapshot.json_docs[0].key, "space-a-turn");
        assert!(snapshot.blobs.is_empty());
        assert_eq!(
            archive_memory_space_scope(&snapshot),
            Some(MemorySpaceProjectionScope {
                scope: MemoryArchiveScope::subject(
                    source_scope.memory_space_id,
                    source_scope.mounted_subject_id,
                )
                .unwrap(),
                private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            })
        );
    }

    #[test]
    fn memory_space_import_identity_is_exact_and_full_store_snapshots_are_rejected() {
        let mut projection = snapshot_with_docs();
        let source_scope = scope("space:a", "subject:a");
        projection.json_docs.retain(|doc| doc.key == "space-a-turn");
        project_memory_space_snapshot(
            &mut projection,
            &source_scope,
            false,
            false,
            projection_capacity(),
            8,
        )
        .unwrap();
        let source_archive_scope = MemoryArchiveScope::subject(
            source_scope.memory_space_id.clone(),
            source_scope.mounted_subject_id.clone(),
        )
        .unwrap();
        ensure_archive_memory_space_identity(&projection, &source_archive_scope).unwrap();
        assert!(ensure_archive_memory_space_identity(
            &projection,
            &MemoryArchiveScope::subject("space:a", "subject:b").unwrap(),
        )
        .is_err());

        let full_store = snapshot_with_docs();
        assert!(ensure_archive_memory_space_identity(&full_store, &source_archive_scope).is_err());
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[test]
    fn memory_space_import_rejects_old_and_unknown_archive_schema_before_write() {
        let profile = ProfileId::DesktopMacosEmbeddedSdk;
        let target = StorePlatform::open_in_memory(
            StoreBackendConfig::in_memory(profile).expect("in-memory target config"),
        )
        .expect("open in-memory target");
        let source_scope = scope("space:a", "subject:a");
        let mut projection = snapshot_with_docs();
        projection.json_docs.retain(|doc| doc.key == "space-a-turn");
        project_memory_space_snapshot(
            &mut projection,
            &source_scope,
            false,
            false,
            projection_capacity(),
            8,
        )
        .unwrap();
        let source_archive_scope = MemoryArchiveScope::subject(
            source_scope.memory_space_id.clone(),
            source_scope.mounted_subject_id.clone(),
        )
        .unwrap();
        let valid_root = governed_scope_archive_root_from_snapshot(
            &projection,
            source_archive_scope.clone(),
            MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        )
        .unwrap();

        for rejected_schema in [
            "beetle_memory_store_schema_v3",
            "unknown_memory_store_schema_v999",
        ] {
            let mut rejected_projection = projection.clone();
            rejected_projection.schema_id = rejected_schema.to_string();
            rejected_projection.schema_manifest.schema_id = rejected_schema.to_string();
            let before = target
                .export_store_snapshot()
                .expect("snapshot before reject");
            let error = import_memory_space_from_platform_with_budget(
                &target,
                MemorySpaceImportRequest {
                    scope: source_archive_scope.clone(),
                    expected_private_material_policy:
                        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
                    archive: MemorySpaceArchive::from_snapshot(
                        valid_root.clone(),
                        rejected_projection,
                    ),
                },
                None,
            )
            .expect_err("old or unknown migration archive schema must fail closed");
            assert_eq!(error.stage(), "store_snapshot_import");
            let after = target
                .export_store_snapshot()
                .expect("snapshot after reject");
            assert_eq!(after.state_fingerprint(), before.state_fingerprint());
            assert_eq!(after.event_fingerprint(), before.event_fingerprint());
        }
    }
}

//! 记忆与会话抽象。仅定义 trait 与类型，不依赖 platform。
//! Memory and session abstraction. Traits only; no platform dependency.
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
mod local_time;
use crate::bus::PcMsg;
use crate::error::Result;
pub use local_time::UserLocalTimeContext;
use serde::{Deserialize, Serialize};

pub use crate::bus::IngressKind;

#[cfg(all(
    any(test, feature = "nonproduction-replay-harness"),
    not(any(target_arch = "xtensa", target_arch = "riscv32"))
))]
mod archive_benchmark;
mod archive_plane;
mod archive_search;
mod archive_selector;
pub mod authorization;
mod autonomy_strategy;
mod context_window;
mod continuity_capsule;
mod continuity_snapshot;
mod core_revision_ledger;
mod execution_state;
mod external_knowledge;
mod felt_significance;
mod governed_evidence_document;
mod governed_memory_owner;
mod governed_memory_validity;
mod governed_post_image;
#[cfg(all(
    any(test, feature = "nonproduction-replay-harness"),
    not(any(target_arch = "xtensa", target_arch = "riscv32"))
))]
mod harness;
mod hygiene;
mod identity;
mod inner_conflict;
mod inner_life;
mod intelligence_replay;
mod internal_memory_topology;
mod llm_json;
mod long_term;
mod long_term_control;
mod long_term_extraction;
mod long_term_version;
mod maintenance;
mod memory_facet;
mod memory_governance;
mod memory_privacy;
mod mental_privacy;
mod mutation_operation;
mod next_gen_contract;
mod outer_voice;
mod perception;
#[cfg(all(
    any(test, feature = "nonproduction-replay-harness"),
    not(any(target_arch = "xtensa", target_arch = "riscv32"))
))]
mod persona_governance_benchmark;
mod persona_priority;
#[cfg(all(
    any(test, feature = "nonproduction-replay-harness"),
    not(any(target_arch = "xtensa", target_arch = "riscv32"))
))]
mod persona_regression;
mod personality_closure;
mod post_turn_governance;
mod post_turn_learning;
mod private_docs;
mod private_garden;
mod private_garden_governance;
mod profile;
mod prompt_context;
mod prompt_context_stages;
mod prompt_sanitizer;
mod recall_anchor;
#[cfg(all(
    any(test, feature = "nonproduction-replay-harness"),
    not(any(target_arch = "xtensa", target_arch = "riscv32"))
))]
mod recall_benchmark;
mod recall_contract;
mod recall_delivery;
mod recall_inspection;
mod recall_rerank;
mod recall_router;
mod recent_persona_evidence;
mod relationship_constitution;
mod relationship_portfolio;
mod relationship_topology;
mod self_authored_core;
mod self_continuity;
mod self_model;
mod self_runtime;
mod self_scope;
mod self_state;
mod session_summary_refresh;
mod shared_factual_plane;
mod shared_memory_governance;
mod skill_routing;
mod soul_aggregates;
mod soul_pulse;
mod subject_shell;
mod subject_soul_provisioning;
mod subject_space;
mod subject_working_continuity;
mod temperament_continuity;
mod transcript;
mod turn_commit;
mod turn_continuity_evidence;
mod turn_ledger;
mod turn_persona_learning;
mod visual_long_term;
mod work_continuity;
mod world_sense;
mod write_candidate;
mod write_coordination;

pub use crate::constants::SESSION_SUMMARY_MAX_LEN;
#[cfg(all(
    any(test, feature = "nonproduction-replay-harness"),
    not(any(target_arch = "xtensa", target_arch = "riscv32"))
))]
pub use archive_benchmark::{
    run_archive_benchmark_case, run_archive_benchmark_suite, ArchiveBenchmarkCase,
    ArchiveBenchmarkResult,
};
pub use archive_plane::build_archive_evidence_block;
pub(crate) use archive_search::parse_daily_note_observed_at;
pub use archive_search::{
    archive_get_default_content_len, get_archive_record, search_archive_records,
    search_archive_records_detailed, ArchiveRecord, ArchiveRecordLocator, ArchiveRecordSource,
    ArchiveSearchHit, ArchiveSearchQuery, ArchiveSearchQueryReport, ArchiveSearchResult,
    ArchiveSearchSourceStats, MAX_ARCHIVE_GET_CONTENT_LEN, MAX_ARCHIVE_SEARCH_LIMIT,
};
pub(crate) use archive_selector::select_archive_hits_for_prompt_with_report;
pub use archive_selector::{
    ArchivePromptSelectionReport, ArchivePromptSelectionResult, ArchivePromptSelectionSourceStats,
};
pub(crate) use autonomy_strategy::estimate_autonomy_strategy_chars;
pub(crate) use autonomy_strategy::{
    autonomy_idle_interval_secs, run_autonomy_strategy_refresh_with_state,
};
pub use autonomy_strategy::{
    compile_autonomy_cadence_readout, render_autonomy_strategy_block,
    run_autonomy_strategy_refresh, AutonomyCadenceAvailability, AutonomyCadenceReadoutV1,
    AutonomyGovernanceTendency, AutonomyIdleDisposition, AutonomyStrategy,
    AutonomyStrategyRefreshContext, AutonomyStrategyRefreshInput, AutonomyStrategyRefreshOutcome,
    AUTONOMY_CADENCE_READOUT_SCHEMA_VERSION, AUTONOMY_STRATEGY_SYSTEM_PROMPT,
    AUTONOMY_STRATEGY_TOTAL_CHAR_LIMIT,
};
pub use context_window::build_context_messages;
#[cfg(test)]
pub(crate) use continuity_capsule::apply_continuity_capsule_drafts;
pub(crate) use continuity_capsule::build_post_reply_continuity_drafts;
pub use continuity_capsule::{
    build_continuity_capsule_operator_summary, continuity_capsule_set_digest,
    inspect_continuity_capsule_recall, plan_continuity_capsules, render_continuity_capsule_block,
    sort_continuity_capsules_by_recency, ContinuityCapsule, ContinuityCapsuleChanges,
    ContinuityCapsuleDraft, ContinuityCapsuleKind, ContinuityCapsuleOperatorSummary,
    ContinuityCapsuleRecallInspectionInput, ContinuityCapsuleScopeKind, ContinuityCapsuleSource,
    ContinuityCapsuleStatus, ContinuityCapsuleStore, ContinuityCapsuleWriteOutcome,
    MAX_CONTINUITY_CAPSULES, MAX_CONTINUITY_CAPSULES_PER_SCOPE, REL_PATH_CONTINUITY_CAPSULES,
};
#[cfg(test)]
pub(crate) use continuity_snapshot::import_continuity_snapshot;
pub(crate) use continuity_snapshot::select_active_continuity_snapshot_chat_ids;
pub use continuity_snapshot::{
    coalesce_continuity_snapshot_import_plans, plan_continuity_snapshot_import,
    render_continuity_snapshot_markdown, select_personality_governance_targets, ContinuitySnapshot,
    ContinuitySnapshotImportContext, ContinuitySnapshotImportDecision,
    ContinuitySnapshotImportMode, ContinuitySnapshotImportOutcome, ContinuitySnapshotImportPlan,
    ContinuitySnapshotImportWriteSet, ContinuitySnapshotKindCount, ContinuitySnapshotManifest,
    ContinuitySnapshotMode, ContinuitySnapshotPlannedWrite, ContinuitySnapshotSummaryWrite,
};
pub(crate) use continuity_snapshot::{export_continuity_snapshot, ContinuitySnapshotExportContext};
pub(crate) use core_revision_ledger::compact_core_revision_ledger_for_profile;
pub use core_revision_ledger::{
    append_core_revision_record, build_core_revision_timeline,
    compute_core_revision_governance_digest, core_revision_observation_due_at, correction_pressure,
    has_recent_matching_adopted_change, has_recent_matching_rejected_change,
    recent_adopted_revision, recent_rejected_direction_count,
    render_core_revision_governance_block, render_core_revision_ledger_block,
    CoreRevisionActionKind, CoreRevisionConflictClass, CoreRevisionCorrectionKind,
    CoreRevisionGovernanceDigest, CoreRevisionLedger, CoreRevisionOutcome, CoreRevisionRecord,
    CoreRevisionRecordChange, CoreRevisionTimelineEntry,
};
pub use execution_state::{
    render_execution_state_block, run_execution_state_refresh, ExecutionState,
    ExecutionStateRefreshContext, ExecutionStateRefreshInput, ExecutionStateRefreshOutcome,
    ExecutionStateStore, ExecutionStatus, EXECUTION_STATE_SYSTEM_PROMPT, REL_PATH_EXECUTION_STATES,
};
pub(crate) use execution_state::{
    run_execution_state_refresh_with_state, seed_execution_state_from_turn,
    should_refresh_execution_state, ProvisionalExecutionStateInput,
};
pub use external_knowledge::{
    flatten_external_snippet_whitespace, normalize_external_grounded_snippets,
    sanitize_external_snippet_text, ExternalGroundedSnippetV1,
    FORBIDDEN_PROJECTION_PRIVATE_MARKERS, MAX_EXTERNAL_GROUNDED_SNIPPETS,
    MAX_EXTERNAL_SNIPPET_COLLECTION_ID_BYTES, MAX_EXTERNAL_SNIPPET_CONTENT_BYTES,
    MAX_EXTERNAL_SNIPPET_ID_BYTES, MAX_EXTERNAL_SNIPPET_LOCATOR_BYTES,
    MAX_EXTERNAL_SNIPPET_SOURCE_SYSTEM_BYTES, MAX_EXTERNAL_SNIPPET_TITLE_BYTES,
    MAX_EXTERNAL_SNIPPET_TOTAL_CONTENT_BYTES,
};
pub(crate) use felt_significance::{
    build_felt_significance_refresh_input, run_felt_significance_refresh_with_state,
    FeltSignificanceRefreshCandidate,
};
pub use felt_significance::{
    render_felt_significance_block, FeltSignificance, FeltSignificanceRefreshOutcome,
    FELT_SIGNIFICANCE_SYSTEM_CONTRACT, FELT_SIGNIFICANCE_TOTAL_CHAR_LIMIT,
};
pub use governed_evidence_document::{
    evidence_document_visible_to_subject, governed_evidence_document_content_digest,
    governed_evidence_source_locator_digest, governed_evidence_source_ref_from_document,
    plan_governed_evidence_document_delete, plan_governed_evidence_document_upsert,
    scoped_governed_evidence_document_key, scoped_governed_evidence_source_ref_key,
    validate_governed_evidence_document, validate_governed_evidence_document_draft,
    validate_governed_evidence_source_ref, EvidenceDocumentScope, GovernedEvidenceDocument,
    GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDeletePlan,
    GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentPlan, GovernedEvidenceDocumentReadStore,
    GovernedEvidenceDocumentRejection, GovernedEvidenceDocumentSourceKind,
    GovernedEvidenceSourceRef, GOVERNED_EVIDENCE_DOCUMENT_SCHEMA_VERSION,
    GOVERNED_EVIDENCE_SOURCE_REF_SCHEMA_VERSION, MAX_GOVERNED_EVIDENCE_DOCUMENT_BODY_BYTES,
    MAX_GOVERNED_EVIDENCE_DOCUMENT_BYTES, MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNKS,
    MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNK_BYTES,
};
pub use governed_memory_owner::{
    governed_long_term_owner_evidence_bindings, governed_memory_recall_candidate_id,
    perception_episode_safe_evidence_ref, GovernedEvidenceBinding, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, GovernedOwnerRevisionRef,
};
pub use governed_memory_validity::{
    build_current_dynamic_state_resolution_report, build_governed_recall_eligibility_report,
    build_historical_dynamic_state_resolution_report, build_memory_update_lineage_report,
    build_procedural_memory_delivery_report, build_public_safe_procedural_memory_delivery_report,
    build_runtime_skill_premise_evaluation_report, decide_governed_recall_eligibility,
    finalize_procedural_memory_delivery_report, primary_governed_recall_reason,
    DynamicStateResolutionReport, ForgettingDecisionReport, ForgettingOperation,
    GovernedContractFailure, GovernedContractValidation, GovernedOwnerTermination,
    GovernedOwnerValidity, GovernedProfileBudgetDrop, GovernedRecallAuthorityGates,
    GovernedRecallDisclosure, GovernedRecallEligibility, GovernedRecallEligibilityDecision,
    GovernedRecallEligibilityReason, GovernedRecallEligibilityReport, GovernedRecallLifecycleFacts,
    GovernedRecallTemporalQuery, GovernedRequiredPremiseGate, GovernedSourceLifecycleError,
    GovernedUpdateLineageItem, MemoryUpdateLineageFailure, MemoryUpdateLineageReport,
    PremiseEvaluationDecision, PremiseEvaluationItem, PremiseEvaluationReport, PremiseTypedSource,
    ProceduralMemoryDeliveryReport, GOVERNED_MEMORY_LIFECYCLE_SCHEMA_VERSION,
    MAX_GOVERNED_ELIGIBILITY_REASONS, MAX_GOVERNED_PREMISE_DECISION_REF_BYTES,
};
pub use governed_post_image::{GovernedDocumentImage, GovernedPostImageValidation};
pub(crate) use hygiene::run_memory_hygiene_jobs;
pub use hygiene::{
    inspect_memory_hygiene, render_memory_hygiene_inspection_markdown,
    run_memory_retention_compaction, MemoryHygieneContext, MemoryHygieneInspection,
    MemoryHygieneOutcome,
};
pub(crate) use inner_conflict::{
    build_inner_conflict_refresh_input, run_inner_conflict_refresh_with_state,
    InnerConflictRefreshCandidate,
};
pub use inner_conflict::{
    render_inner_conflict_block, InnerConflict, InnerConflictRefreshOutcome,
    INNER_CONFLICT_MAX_REVIEW_AFTER_SECS, INNER_CONFLICT_SYSTEM_CONTRACT,
    INNER_CONFLICT_TOTAL_CHAR_LIMIT,
};
pub(crate) use inner_life::estimate_inner_life_chars;
pub(crate) use inner_life::run_inner_life_refresh_with_state;
pub use inner_life::{
    render_inner_life_block, run_inner_life_refresh, InnerLife, InnerLifeRefreshContext,
    InnerLifeRefreshInput, InnerLifeRefreshOutcome, INNER_LIFE_SYSTEM_PROMPT,
    INNER_LIFE_TOTAL_CHAR_LIMIT,
};
pub use intelligence_replay::{
    inspect_intelligence_replay, IntelligenceReplayAlert, IntelligenceReplayAlertCode,
    IntelligenceReplayInspection, IntelligenceReplayTurnDigest,
};
pub(crate) use internal_memory_topology::{
    render_internal_memory_topology_block, InternalMemoryLayerFocus,
};
pub use long_term::{
    canonical_evidence_ref_from_source, filter_and_rank_long_term_entries,
    long_term_memory_evidence_summary, lookup_long_term_memory_slot,
    parse_explicit_long_term_slot_query, plan_long_term_memory_owner_mutation,
    plan_long_term_memory_upsert, recall_long_term_memory_block,
    render_exact_long_term_memory_block, render_long_term_memory_block,
    scoped_long_term_control_storage_key, scoped_long_term_control_storage_prefix,
    scoped_long_term_memory_storage_key, scoped_long_term_memory_storage_prefix,
    score_long_term_memory_query_match, validate_long_term_factual_admission, CanonicalEntityKey,
    CanonicalEntityKind, CanonicalEntityRef, CanonicalEvidenceRef, LongTermMemoryConfidence,
    LongTermMemoryDraft, LongTermMemoryEntry, LongTermMemoryEntryPlan,
    LongTermMemoryEntryRejection, LongTermMemoryEvidenceState, LongTermMemoryEvidenceSummary,
    LongTermMemoryFreshness, LongTermMemoryKind, LongTermMemoryOwnerMutation,
    LongTermMemoryProvenance, LongTermMemoryQuery, LongTermMemoryReadStore, LongTermMemorySlot,
    LongTermMemorySlotLookup, LongTermMemorySourceScope, LongTermMemorySourceType,
    LongTermMemoryStaleHint, LongTermMemoryStore, LongTermVisualReplayLineage,
    MemorySemanticJudgmentSource, MemorySubjectVisibilityDecision, MemorySubjectVisibilityPolicy,
    PrivateFactScope, MAX_LONG_TERM_GOVERNED_EVIDENCE_REFS, MAX_LONG_TERM_MEMORY_BLOCK_LEN,
    MAX_LONG_TERM_MEMORY_CONTENT_LEN, MAX_LONG_TERM_MEMORY_ITEMS, MAX_LONG_TERM_MEMORY_KEYWORDS,
    MAX_LONG_TERM_MEMORY_KEYWORD_LEN, REL_PATH_LONG_TERM_MEMORIES,
};
pub(crate) use long_term::{
    canonicalize_long_term_memory_entry, compare_long_term_memory_query_results,
    govern_long_term_memory_entries, inspect_long_term_memory_merge_guard,
    long_term_memory_effective_stale_hint, long_term_memory_entry_from_draft,
    long_term_memory_evidence_state, long_term_memory_matches_query, merge_long_term_memory_entry,
    recall_long_term_memory_entries, score_long_term_memory_recall_breakdown,
    select_long_term_recall_entries, LongTermMemoryMergeGuardDecision,
};
pub(crate) use long_term::{
    recall_long_term_memory_block_with_lineage, render_exact_long_term_memory_block_with_lineage,
};
pub use long_term_control::{
    bind_long_term_control_audit_batch, bind_long_term_version_mutation,
    finish_long_term_memory_control_page, get_long_term_memory_control_detail,
    list_long_term_memory_control_page, plan_long_term_memory_control_mutation,
    plan_long_term_memory_control_page, plan_long_term_memory_governance_policy_mutation,
    validate_long_term_control_post_image, BoundLongTermVersionReportIdentity,
    BoundLongTermVersionRetention, BoundVersionMutation, ControlEffectRef,
    LongTermControlCatalogRow, LongTermControlOperation, LongTermControlPagePlan,
    LongTermControlPostImageClosure, LongTermInvalidationContract, LongTermInvalidationReasonCode,
    LongTermMemoryControlAuditEvent, LongTermMemoryControlDetailRequest,
    LongTermMemoryControlListRequest, LongTermMemoryControlMutationPlan,
    LongTermMemoryControlMutationRequest, LongTermMemoryControlReadStore,
    LongTermMemoryControlRevision, LongTermMemoryControlRevisionIntent, LongTermMemoryControlWrite,
    LongTermMemoryGovernancePolicyMutationPlan, LongTermMemoryHumanConfirmationAuthority,
    LongTermMemoryOwnerWrite, LongTermMemoryTombstone, LongTermMemoryVersionMutationIntent,
    LongTermTombstoneScope, LongTermTransitionBasis, LongTermVersionOwnerSnapshot,
    MemoryDeferredGovernanceImpactReport, MemoryGovernancePolicyMutation,
    MemoryGovernancePolicyMutationReport, MemoryGovernancePolicyRef, MemoryGovernanceSelector,
    MemoryGovernanceSuppressionDuration, MemoryLongTermAffectedFacetDoc,
    MemoryLongTermAffectedRecord, MemoryLongTermControlDecision, MemoryLongTermControlView,
    MemoryLongTermDetailReport, MemoryLongTermGovernancePolicy, MemoryLongTermListReport,
    MemoryLongTermMutation, MemoryLongTermMutationReport, MemoryLongTermRecordReport,
    MemoryLongTermSelector, MemoryLongTermTarget, MemoryLongTermTargetResolutionReport,
    MemoryLongTermTombstoneRef, MemoryProjectionImpactReport, LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_CONTROL_SCHEMA_VERSION,
    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
};
#[cfg(any(test, feature = "nonproduction-replay-harness"))]
pub(crate) use long_term_extraction::{
    apply_long_term_memory_extraction, apply_long_term_memory_extraction_with_report,
};
pub use long_term_extraction::{
    build_long_term_memory_extraction_input, evaluate_long_term_memory_extraction_turn,
    mark_long_term_memory_extraction_deferred, mark_long_term_memory_extraction_processed,
    mark_long_term_memory_extraction_requested, parse_long_term_memory_extraction_response,
    parse_long_term_memory_extraction_response_strict, persist_long_term_memory_extraction_state,
    plan_long_term_memory_extraction_with_report, run_long_term_memory_refresh,
    run_long_term_memory_refresh_strict, LongTermMemoryDraftAdmissionPolicy,
    LongTermMemoryExtractionApplyReport, LongTermMemoryExtractionState,
    LongTermMemoryExtractionStateStore, LongTermMemoryExtractionTurnDecision,
    LongTermMemoryExtractionTurnInput, LongTermMemoryRefreshContext, LongTermMemoryRefreshOutcome,
    ParsedLongTermMemoryExtraction, LONG_TERM_MEMORY_EXTRACTION_BATCH,
    LONG_TERM_MEMORY_EXTRACTION_RECENT_N, LONG_TERM_MEMORY_EXTRACTION_SYSTEM_PROMPT,
    REL_PATH_LONG_TERM_EXTRACTION_STATES,
};
pub use long_term_version::{
    bind_long_term_version_creation, build_long_term_current_recall_authority,
    build_long_term_current_recall_authority_with_verified_scope,
    build_long_term_historical_recall_authority, validate_long_term_scope_manifest_root,
    BoundLongTermVersionCreation, LongTermCurrentRecallAuthority,
    LongTermHistoricalRecallAuthority, LongTermMemoryVersionCreateIntent,
    LongTermVersionRetentionLease, VerifiedLongTermScopeManifest,
};
pub use long_term_version::{
    long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, project_current_long_term_recall_lifecycle_facts,
    project_historical_long_term_recall_lifecycle_facts, project_long_term_owner_validity,
    select_long_term_current_recall_query_time, select_long_term_historical_recall_query_time,
    select_long_term_version_as_of, select_long_term_version_current,
    validate_long_term_version_head_closure, GovernedOwnerTransition,
    LongTermMemoryCorrectionEvidence, LongTermMemoryCorrectionLifecycle,
    LongTermMemoryGovernedContent, LongTermMemoryHeadManifest,
    LongTermMemoryHumanConfirmationEvidence, LongTermMemoryRetainedRevisionDigest,
    LongTermMemoryVersionHeadBinding, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionMaterialImage, LongTermMemoryVersionOrigin,
    LongTermMemoryVersionReadProjection, LongTermMemoryVersionScopeBuilder,
    LongTermMemoryVersionScopeManifest, LongTermMemoryVersionTransitionBinding,
    LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
};
pub use maintenance::{
    run_post_reply_memory_maintenance, ContinuityCapsuleMaintenanceOutcome,
    LongTermMemoryRefreshRequestOutcome, PostReplyMemoryMaintenanceContext,
    PostReplyMemoryMaintenanceInput, PostReplyMemoryMaintenanceOutcome,
};
pub use memory_facet::{
    build_governed_evidence_document_facet_index_doc, build_long_term_memory_facet_index_doc,
    extract_mixed_lexical_terms, memory_facet_manifest_key, memory_facet_posting_key,
    scoped_memory_facet_owner_storage_key, validate_memory_facet_delta_post_image,
    validate_memory_facet_manifest, validate_memory_facet_owner_for_verified_postings,
    validate_memory_facet_post_image, validate_memory_facet_post_image_with_owners,
    validate_memory_facet_posting, validate_memory_facet_posting_with_verified_manifest,
    validate_memory_facet_read_chain, verify_memory_facet_manifest, FacetCoverageSelectionReport,
    FacetIndexRebuildReport, FacetRankFusionCandidateReport, FacetRankFusionReport,
    FacetReportAudience, FacetReportView, HumanFacetSuggestion, MemoryFacet,
    MemoryFacetContractValidation, MemoryFacetIndexDoc, MemoryFacetIndexManifest,
    MemoryFacetNamespace, MemoryFacetOwnerObservations, MemoryFacetOwnerVersion,
    MemoryFacetPostImageClosure, MemoryFacetPostingDoc, MemoryFacetPostingRevision,
    MemoryFacetStatus, MemoryFacetValidationError, MemoryFacetValue, QueryFacet, QueryFacetInput,
    QueryFacetMatchKind, QueryFacetParseOutcome, QueryFacetParser, StructuredFacetParseOutcome,
    StructuredFacetParser, TemporalAnchor, TemporalAnchorKind, TemporalAnchorPrecision,
    VerifiedMemoryFacetManifest, VerifiedMemoryFacetPosting,
    MAX_EVIDENCE_DOCUMENT_FACET_LEXICAL_TERMS, MEMORY_FACET_INDEX_NAMESPACE,
    MEMORY_FACET_POSTING_NAMESPACE, MEMORY_FACET_SCHEMA_VERSION,
};
pub(crate) use memory_governance::run_memory_governance_kernel;
pub use memory_governance::{
    MemoryGovernanceContext, MemoryGovernanceInput, MemoryGovernanceOutcome,
};
pub use memory_privacy::MemoryPrivacyClass;
pub(crate) use mental_privacy::{
    collect_private_targets, render_mental_privacy_boundary_block,
    render_mental_privacy_disclosure_adjudication_block,
    render_mental_privacy_governance_fallback_block, run_boundary_persona_refresh_with_state,
    run_mental_privacy_review,
};
pub use mental_privacy::{
    mental_privacy_adjudication_failure_fallback, mental_privacy_safety_baseline,
    run_mental_privacy_disclosure_adjudication, BoundaryDisclosureStyle, BoundaryPersonaPosture,
    BoundaryPersonaRefreshContext, BoundaryPersonaRefreshInput, BoundaryPersonaRefreshOutcome,
    BoundaryPersonaState, MentalPrivacyConsentLog, MentalPrivacyDisclosureAdjudication,
    MentalPrivacyDisclosureAdjudicationContext, MentalPrivacyDisclosureAdjudicationInput,
    MentalPrivacyEnvelope, MentalPrivacyLayer, MentalPrivacyLogStage, MentalPrivacyOwnerAccessMode,
    MentalPrivacyQuotePolicy, MentalPrivacyRequester, MentalPrivacyReviewContext,
    MentalPrivacyReviewInput, MentalPrivacyReviewOutcome, MentalPrivacyShareAction,
    MentalPrivacyState, MentalPrivacyStore, MentalPrivacyVisibility, RelationalBoundaryState,
    MENTAL_PRIVACY_SYSTEM_CONSTRAINT, MENTAL_PRIVACY_TARGET_INNER_LIFE,
    MENTAL_PRIVACY_TARGET_SELF_CONTINUITY, MENTAL_PRIVACY_TARGET_SELF_MODEL,
    REL_PATH_MENTAL_PRIVACY_STATES,
};
pub use mutation_operation::{
    MemoryMutationAuditRecord, MemoryMutationBusinessResult, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryMutationReceipt,
    MemoryMutationReplayDecision, ResidueCounts, ResidueSelection, MEMORY_MUTATION_AUDIT_NAMESPACE,
    MEMORY_MUTATION_RECEIPT_NAMESPACE, MEMORY_MUTATION_RECEIPT_SCHEMA_VERSION,
};
pub use next_gen_contract::{
    build_core_revision_diff_from_record, build_edge_memory_appliance_gate_report,
    build_memory_autopilot_gate_report, build_memory_graph_persistence_plan,
    build_next_gen_contract_matrix, build_privacy_vault_gate_report,
    build_procedural_evolution_gate_report,
    build_relationship_boundary_audit_from_constitution_audit, build_soul_compact_digest,
    build_soul_feedback_report_from_turn_ledger,
    build_soul_growth_proposal_from_core_revision_record,
    build_soul_growth_proposals_from_core_revision_ledger, build_soul_kernel2_gate_report,
    build_soul_regression_suite_report, build_temporal_memory_graph_from_evidence,
    build_temporal_memory_graph_from_parts, build_temporal_memory_graph_gate_report,
    build_vault_migration_preflight, build_workbench_gate_report,
    compile_edge_memory_budget_report, memory_graph_backlink_key,
    memory_graph_integrity_incident_token, memory_graph_recall_index_digest,
    memory_graph_recall_index_key, memory_graph_scope_digest, memory_graph_scope_manifest_key,
    memory_graph_scope_prefix, memory_graph_scope_revision_key, plan_memory_autopilot_for_profile,
    plan_temporal_memory_graph_write, promote_task_experience_to_procedure,
    redact_private_soul_graph_material, rerank_recall_with_temporal_graph,
    rerank_recall_with_temporal_graph_and_facets, scoped_memory_graph_storage_key,
    validate_memory_graph_physical_chain, validate_memory_graph_post_image,
    validate_memory_graph_read_chain, validate_memory_graph_revision_doc,
    validate_memory_graph_scope_manifest, validate_memory_graph_snapshot_with_owners,
    AutopilotAuditReport, CompactGraphIndex, CompactMemoryGraph, CompactSoulProfile,
    ConsolidationProposal, CoreRevisionDiff, DeviceSyncProposal, DeviceTrustRecord,
    DroppedProjectionCandidate, EdgeMemoryApplianceGateReport, EdgeMemoryBudgetReport,
    EdgeRecoveryFixture, EncryptedSnapshotEnvelope, EvidenceBacklink, GraphFacetPropagationContext,
    GraphRecallCandidateScore, GraphRecallExpansionBudget, GraphRecallExpansionBudgetReport,
    GraphRecallRerankReport, ImportanceDecayModel, MemoryAutopilotGateReport, MemoryAutopilotInput,
    MemoryAutopilotPlan, MemoryGraphBacklinkMembership, MemoryGraphDependencyRef, MemoryGraphEdge,
    MemoryGraphEdgeKind, MemoryGraphEdgeMembership, MemoryGraphEvidence, MemoryGraphInspectView,
    MemoryGraphListFilter, MemoryGraphListReport, MemoryGraphListRequest, MemoryGraphNode,
    MemoryGraphNodeKind, MemoryGraphNodeMembership, MemoryGraphOwnerBinding,
    MemoryGraphOwnerObservations, MemoryGraphPageBacklink, MemoryGraphPageEdge,
    MemoryGraphPageNode, MemoryGraphPersistencePlan, MemoryGraphPostImageClosure,
    MemoryGraphPublicSourceKind, MemoryGraphReadChainValidation, MemoryGraphReadState,
    MemoryGraphRecallIndexDoc, MemoryGraphRevisionDoc, MemoryGraphScopeManifest,
    MemoryGraphUntouchedEvidenceOwner, MemoryGraphWritePlan, MemoryHygieneDiff,
    MemoryOperationSkill, NextGenCapabilityContract, NextGenContractValidation, NextGenPhase,
    PrivacyVaultGateReport, PrivateDisclosureIntegrityGuard, PrivateMaterialRedactionReport,
    ProceduralEvolutionGateReport, ProceduralMemoryPromotionInput, ProceduralMemoryPromotionPolicy,
    ProceduralMemoryPromotionReport, ProceduralMemoryRecordV2, ProcedureGenome,
    ProjectionBudgetDecision, ProjectionFaithfulnessCheck, ProjectionPrivacyDecision,
    RelationshipBoundaryAudit, SkillEvolutionReport, SoulCompactDigest, SoulFeedbackReport,
    SoulGrowthDecision, SoulGrowthProposal, SoulKernel2GateReport, SoulRegressionSuite,
    SubjectProjectionBoundaryProtocolReport, SubjectProjectionMountReport, SubjectProjectionReport,
    SubjectProjectionWorkIntegrityReport, TaskExperienceToProcedure,
    TemporalMemoryGraphBuildReport, TemporalMemoryGraphGateReport, TemporalValidity, VaultManifest,
    VaultMigrationPreflight, WorkbenchApiMap, WorkbenchGateReport, WorkbenchSurface,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE, MEMORY_GRAPH_SCHEMA_VERSION,
};
pub(crate) use outer_voice::run_outer_voice_refresh_with_state;
pub use outer_voice::{
    render_outer_voice_block, OuterVoice, OuterVoiceRefreshContext, OuterVoiceRefreshInput,
    OuterVoiceRefreshOutcome, SubjectExpressionDiscipline, OUTER_VOICE_SYSTEM_PROMPT,
    OUTER_VOICE_TOTAL_CHAR_LIMIT,
};
pub use perception::{
    derive_contextual_user_attribution, perception_episode_semantic_digest, AttributionConfidence,
    PerceptionCapabilitySnapshot, PerceptionCapabilityState, PerceptionEpisodeSourceRef,
    PerceptionInputEnvelope, PerceptionMediaPart, PerceptionModality, PerceptionRetentionCeiling,
    PerceptionScope, PerceptionSource, PerceptionSourceDependentEdgeV1,
    PerceptionSourceDependentKindV1, PerceptionSourceDependentsRootV1, PerceptionSourceKey,
    PerceptionSourceKind, PerceptionSourceRef, PerceptionTime, PerceptionUnavailableReason,
    PerceptionView, SubjectAttribution, VisualAttributionDecision, VisualAttributionInput,
    VisualCaptureContext, VisualCaptureForm, VisualClassification, VisualDerivationManifest,
    VisualDeviceUse, VisualEvidenceOrigin, VisualFrame, VisualFrameStream, VisualImage,
    VisualInput, VisualInputKind, VisualMediaUnit, VisualObservation, VisualObservationUncertainty,
    VisualSceneAttributionEvidence, VisualSensitivity, VisualTileSource, VisualTransformKind,
    VisualTransformStep, VisualVideo, VisualView, MAX_PERCEPTION_SOURCE_DEPENDENT_EDGES_V1,
    MAX_WORLD_PERCEPTION_VIEWS, PERCEPTION_SOURCE_DEPENDENTS_SCHEMA_V1,
};
#[cfg(all(
    any(test, feature = "nonproduction-replay-harness"),
    not(any(target_arch = "xtensa", target_arch = "riscv32"))
))]
pub use persona_governance_benchmark::{
    run_persona_governance_replay_case, run_persona_governance_replay_suite,
    PersonaGovernanceReplayCase, PersonaGovernanceReplayResult,
};
pub use persona_priority::{
    build_persistent_persona_priority_adjudication, render_persistent_persona_priority_block,
    render_persona_priority_block, run_persona_priority_adjudication,
    should_run_persona_priority_adjudication, PersonaPriorityAdjudication,
    PersonaPriorityAdjudicationInput, PersonaPriorityGrounding, PersonaPriorityRuntimeState,
    PERSONA_PRIORITY_SYSTEM_PROMPT,
};
#[cfg(all(
    any(test, feature = "nonproduction-replay-harness"),
    not(any(target_arch = "xtensa", target_arch = "riscv32"))
))]
pub use persona_regression::{
    run_persona_continuity_case, run_persona_continuity_suite, PersonaContinuityCase,
    PersonaContinuityResult,
};
pub use personality_closure::{
    derive_personality_governance_repair_plan, derive_personality_runtime_governance_gate,
    derive_personality_runtime_governance_gate_from_inspection, inspect_personality_governance,
    render_personality_governance_inspection_markdown,
    render_personality_runtime_governance_gate_block, PersonalityClosureReport,
    PersonalityGovernanceEvent, PersonalityGovernanceInspection,
    PersonalityGovernanceInspectionInput, PersonalityGovernanceRepairAction,
    PersonalityGovernanceRepairPlan, PersonalityRelationshipApplicability,
    PersonalityRelationshipScope, PersonalityRuntimeGovernanceGate,
};
pub use post_turn_governance::{
    build_deferred_governance_queue_report, monotonic_job_ts,
    post_turn_governance_transcript_digest, post_turn_governance_turn_header_digest,
    retry_backoff_secs, DeferredGovernanceJobStatus, DeferredGovernanceJobSummary,
    DeferredGovernanceQueueReport, GovernedWriteDecision, MemoryPlaneGovernanceReport,
    MemoryWriteAuthority, MemoryWriteDomain, PostTurnGovernanceAttemptAuthorityV3,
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
    PostTurnMemoryGovernanceReport, PostTurnPrivateGardenReport, PostTurnSemanticGovernanceReport,
    PrivateGardenAdmissionDecision, SoulCandidateDisposition, SoulCandidateHandoffReport,
    MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS, MAX_POST_TURN_GOVERNANCE_BINDING_REVISIONS,
    MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS,
    POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
    POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_SCHEMA_VERSION,
    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_SCHEMA_VERSION, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_JOB_SCHEMA_VERSION, POST_TURN_GOVERNANCE_PRIVACY_AUTHORITY_SCHEMA_VERSION,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE, POST_TURN_GOVERNANCE_SCOPE_INDEX_SCHEMA_VERSION,
};
pub use post_turn_learning::{
    admit_agent_tool_feedback_for_turn, procedural_producer_control_intent_digest,
    procedural_transcript_state_digest, procedural_turn_header_state_digest,
    reduce_agent_tool_experience_contributions, reduce_agent_tool_method_task_contributions,
    reduce_runtime_skill_usage_contributions, reduce_tool_execution_contributions,
    AdmittedAgentToolEvidenceV1, AdmittedMethodLearningInputV1, AgentSkillUsageFeedbackV1,
    AgentToolExperienceSelectionV1, AgentToolUsageFeedbackV3, GovernanceMethodExtractionSourceV1,
    MemoryTurnProjectionReceiptV2, MethodAdoptionEvidenceV1, MethodAdoptionStatusV1,
    MethodContentRefV1, MethodLearningInputV1, MethodLearningMaterialDispositionV1,
    MethodLearningMaterialPurposeV1, MethodLearningMaterialRefV1,
    MethodLearningMaterialRejectionV1, MethodLearningMaterialSourceV1, MethodLearningMaterialV1,
    MethodLearningProposalV1, MethodTaskContributionRefV1, MethodTaskContributionV1,
    MethodTaskEvaluationV1, MethodTaskEvaluatorV1, MethodTaskOutcomeV1, PostTurnLearningEvidenceV3,
    PostTurnLearningInputV3, ProceduralApplicabilityContextV1, ProceduralAppliedOwnerBindingV1,
    ProceduralContributionErrorV1, ProceduralContributionRefV1, ProceduralEvidenceRejection,
    ProceduralExecutionOutcomeV1, ProceduralFeedbackApplicationLedgerV3,
    ProceduralFeedbackAuthorityV2, ProceduralFeedbackErrorClassV1, ProceduralFeedbackIdentityV1,
    ProceduralFeedbackJobRefV2, ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2,
    ProceduralFeedbackMethodDispositionV1, ProceduralFeedbackReceiptV2,
    ProceduralFeedbackReconciliationCursorV1, ProceduralFeedbackScopeIndexV2,
    ProceduralFeedbackSourceV1, ProceduralHumanConfirmationV1,
    ProceduralLearningReadAvailabilityV1, ProceduralLearningReceiptV1, ProceduralLearningWorkV1,
    ProceduralMethodDispositionPhaseV1, ProceduralMethodDispositionV1,
    ProceduralMethodSourceDependentV1, ProceduralProducerBindingV1, ProceduralProducerClaimsV1,
    ProceduralProducerErrorV1, ProceduralProducerHeadV1, ProceduralProducerPrincipalV1,
    ProceduralProducerRevisionRefV1, ProceduralProducerScopeV1,
    ProceduralProducerSourceAuthorityV1, ProceduralProducerSpecV1, ProceduralProducerStateV1,
    ProceduralProducerToolV1, ProceduralProjectionBindingV1, ProceduralProjectionIdentityV1,
    ProceduralReadAuthorityV1, ProceduralReconciliationBlockV1,
    ProceduralReconciliationCheckpointV1, ProceduralReconciliationCompletionV1,
    ProceduralReconciliationCursorV1, ProceduralReconciliationDependencyPinV1,
    ProceduralReconciliationManifestPinV1, ProceduralReconciliationManifestPinsV1,
    ProceduralReconciliationOwnerProofV1, ProceduralReconciliationPageAuthorityV1,
    ProceduralReconciliationReadDispositionV1, ProceduralReconciliationReceiptV1,
    ProceduralReconciliationTriggerV1, ProceduralReconciliationWorkRefV1,
    ProceduralReconciliationWorkV1, ProceduralRuntimeSkillTransitionV1,
    ProceduralSourceChangeCommitmentV1, ProceduralSourceDependentV1,
    ProceduralSourceDependentsRootV1, ProceduralSourcePostImageV1, ProceduralSourceSensitivity,
    ProceduralSourceTransitionV1, ProceduralSubjectInitializationV1, ProceduralSubjectScopeV1,
    ProceduralSubjectValidityRootV1, ProceduralSubjectValidityStateV1, RuntimeSkillSelectionV1,
    RuntimeSkillUsageContributionV1, RuntimeSkillUsageFeedbackV1, StandardAgentSkillSelectionV1,
    TaskLearningSelectionV1, TaskLearningUsageFeedbackV1, ToolExecutionContributionV1,
    ToolExecutionCountsV1, ToolExecutionFactV1, ToolExecutionOutcome, ToolMethodEvidenceV1,
    MAX_METHOD_LEARNING_MATERIALS, MAX_METHOD_LEARNING_MATERIAL_BYTES,
    MAX_METHOD_LEARNING_PROCEDURE_BYTES, MAX_METHOD_LEARNING_PROPOSALS,
    MAX_METHOD_LEARNING_SOURCE_REFS, MAX_PROCEDURAL_EVIDENCE_ITEMS,
    MAX_PROCEDURAL_FEEDBACK_ACTIVE_JOBS, MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS,
    MAX_PROCEDURAL_FEEDBACK_RECONCILIATION_CURSORS, MAX_PROCEDURAL_METHOD_BYTES,
    MAX_PROCEDURAL_PRODUCERS_PER_SCOPE, MAX_PROCEDURAL_PRODUCER_REVISIONS,
    MAX_PROCEDURAL_PRODUCER_TOOLS, MAX_PROCEDURAL_SOURCE_DEPENDENTS, MAX_PROCEDURAL_SUBJECT_SCOPES,
    POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION, PROCEDURAL_APPLICABILITY_CONTEXT_SCHEMA_VERSION,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_SCHEMA_VERSION, PROCEDURAL_FEEDBACK_JOB_SCHEMA_VERSION,
    PROCEDURAL_FEEDBACK_RECEIPT_SCHEMA_VERSION, PROCEDURAL_FEEDBACK_SCOPE_INDEX_SCHEMA_VERSION,
    PROCEDURAL_PRODUCER_BINDING_SCHEMA_VERSION, PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
};
pub(crate) use private_docs::estimate_private_doc_workspace_chars;
pub(crate) use private_docs::run_private_doc_workspace_refresh_with_state;
pub use private_docs::{
    render_private_doc_workspace_block, run_private_doc_workspace_refresh, PrivateDocEntry,
    PrivateDocWorkspace, PrivateDocWorkspaceRefreshContext, PrivateDocWorkspaceRefreshInput,
    PrivateDocWorkspaceRefreshOutcome, PRIVATE_DOC_WORKSPACE_SYSTEM_PROMPT,
    PRIVATE_DOC_WORKSPACE_TOTAL_CHAR_LIMIT,
};
pub(crate) use private_garden::build_private_garden_preview;
pub use private_garden::{
    build_private_garden_usage, classify_private_garden_doc_path,
    normalize_private_garden_doc_path, render_private_garden_block,
    summarize_private_garden_directories, PrivateGardenDirectorySummary, PrivateGardenDoc,
    PrivateGardenDocRecord, PrivateGardenDocRole, PrivateGardenUsage,
    PRIVATE_GARDEN_MAX_DOCS_PER_CHAT, PRIVATE_GARDEN_MAX_DOC_BYTES,
    PRIVATE_GARDEN_TOTAL_BYTE_LIMIT,
};
pub(crate) use private_garden_governance::run_private_garden_governance_with_state;
pub use private_garden_governance::{
    run_private_garden_governance, run_private_garden_governance_strict,
    PrivateGardenGovernanceContext, PrivateGardenGovernanceInput,
    PrivateGardenGovernanceManifestAction, PrivateGardenGovernanceManifestEntry,
    PrivateGardenGovernanceOutcome, PRIVATE_GARDEN_GOVERNANCE_SYSTEM_PROMPT,
};
pub(crate) use profile::{
    decide_prompt_assembly, decide_self_runtime_authority, memory_capability_profile,
    memory_policy, prompt_context_normalization_budget, prompt_participation_policy,
    shared_long_term_governance_policy, AutonomyStrategyPolicy, ExecutionStatePolicy,
    InnerLifePolicy, LongTermExtractionPolicy, LongTermRecallPolicy, OuterVoicePolicy,
    PrivateDocsPolicy, PrivateGardenGovernancePolicy, SelfContinuityPolicy, SelfModelPolicy,
    SelfRuntimeAuthorityPlan, SessionSummaryPolicy, WorldSensePolicy,
};
pub use profile::{
    MemoryCapabilityClass, MemoryHygieneLevel, MemoryProfile, MemorySystemKind,
    PromptParticipationPlan,
};
pub use prompt_context::{
    compile_inhabited_subject_projection, load_prompt_memory_context,
    BoundaryAndDisclosureProtocol, InhabitedSubjectDroppedCandidate, InhabitedSubjectMount,
    InhabitedSubjectProjection, InhabitedSubjectProjectionInput, ProjectionSourceAuthority,
    PromptMemoryContext, PromptMemoryContextParams, PromptProjectionSource,
    PromptProjectionSurfaceRole, PromptRuntimeCarry, ProtectedRuntimeContext,
    WorkIntegrityCovenant,
};
pub(crate) use prompt_sanitizer::{scrub_memory_prompt_block, scrub_private_source_echoes};
pub use recall_anchor::{
    canonical_recall_evidence_group, recall_evidence_family_group,
    CanonicalRecallEvidenceFamilyGroup, CanonicalRecallEvidenceGroup, RecallEvidenceFamilyInput,
};
#[cfg(all(
    any(test, feature = "nonproduction-replay-harness"),
    not(any(target_arch = "xtensa", target_arch = "riscv32"))
))]
pub use recall_benchmark::{
    compute_recall_benchmark_metrics, run_recall_benchmark_case, run_recall_benchmark_suite,
    RecallBenchmarkCase, RecallBenchmarkMetrics, RecallBenchmarkResult,
};
pub use recall_contract::{
    inspect_archive_recall, inspect_runtime_skill_recall, inspect_shared_factual_recall,
    inspect_task_recall, RecallCandidate, RecallPlane, RecallQuery, RecallScoreBreakdown,
    RecallSelectionReport,
};
pub use recall_delivery::{
    allocate_recall_delivery_candidates, has_recall_delivery_lexical_anchor,
    score_recall_delivery_texts, RecallDeliveryCandidate, RecallDeliveryLexicalScore,
    RecallDeliveryOrderingPolicy, RecallDeliverySelectionDecision,
    RecallDeliverySelectionDropReason, RecallDeliverySelectionReport, RecallDeliveryText,
};
pub use recall_inspection::{
    inspect_working_recall, render_working_recall_inspection_markdown, WorkingRecallInspection,
    WorkingRecallInspectionInput,
};
pub(crate) use recall_rerank::{
    build_cross_plane_rerank_result, build_cross_plane_router_signal_result, plane_signal_score,
    CrossPlaneRerankInput,
};
pub use recall_rerank::{CrossPlanePlaneSignal, CrossPlaneRerankCandidate, CrossPlaneRerankResult};
pub use recall_router::PromptRecallIntent;
pub(crate) use recall_router::{
    build_continuity_recall_query, decide_prompt_recall_route, PromptRecallRouterDecision,
};
pub use recent_persona_evidence::{
    derive_recent_persona_evidence, derive_recent_persona_evidence_from_continuity_evidence,
    load_recent_persona_evidence, render_recent_persona_evidence_block, RecentPersonaEvidence,
    RECENT_PERSONA_EVIDENCE_HISTORY_LOOKBACK, RECENT_PERSONA_EVIDENCE_MEANINGFUL_TURNS,
};
pub(crate) use relationship_constitution::compact_relationship_constitution_for_profile;
pub use relationship_constitution::{
    audit_relationship_constitution, clamp_boundary_persona_to_constitution,
    compile_relationship_constitutional_runtime_input_v1, derive_relationship_constitution,
    enforce_relationship_constitution_share_action, render_relationship_constitution_block,
    sync_relationship_constitution, RelationshipBoundaryShift, RelationshipConstitution,
    RelationshipConstitutionAlignment, RelationshipConstitutionAudit,
    RelationshipConstitutionOverride, RelationshipConstitutionOverrideDomain,
    RelationshipConstitutionStore, RelationshipConstitutionSyncInput,
    RelationshipDisclosureAllowance, RelationshipOuterVoiceShift, RelationshipTaskScopeCeiling,
    REL_PATH_RELATIONSHIP_CONSTITUTIONS,
};
pub use relationship_portfolio::{
    render_relationship_portfolio_block, select_relationship_portfolio_targets,
    sync_relationship_portfolio, touch_relationship_portfolio_selection,
    RelationshipGovernanceState, RelationshipInheritanceMode, RelationshipPortfolio,
    RelationshipPortfolioEntry, RelationshipPortfolioSelectorInput, RelationshipPortfolioStore,
    RelationshipPortfolioSyncOutcome, REL_PATH_RELATIONSHIP_PORTFOLIOS,
};
pub use relationship_topology::{
    render_relationship_topology_block, select_relationship_topology_targets,
    upsert_relationship_topology_entry, RelationshipSelectionTarget, RelationshipSelectorInput,
    RelationshipTopology, RelationshipTopologyEntry, RelationshipTopologyRefreshOutcome,
    RelationshipTopologyStore, RelationshipTopologyUpsertInput, REL_PATH_RELATIONSHIP_TOPOLOGIES,
};
pub use self_authored_core::{
    compute_self_authored_core_expected_prior_v1, plan_self_authored_core_refresh_with_state,
    render_persistent_self_authored_core_block, render_self_authored_core_block, SelfAuthoredCore,
    SelfAuthoredCoreExpectedPriorV1, SelfAuthoredCoreRefreshInput, SelfAuthoredCoreRefreshOutcome,
    SelfAuthoredCoreRefreshPlanV1, SELF_AUTHORED_CORE_SYSTEM_PROMPT,
    SELF_AUTHORED_CORE_TOTAL_CHAR_LIMIT,
};
pub(crate) use self_continuity::estimate_self_continuity_chars;
pub(crate) use self_continuity::run_self_continuity_refresh_with_state;
pub use self_continuity::{
    render_self_continuity_block, run_self_continuity_refresh, touch_self_continuity_runtime,
    SelfContinuity, SelfContinuityRefreshContext, SelfContinuityRefreshInput,
    SelfContinuityRefreshOutcome, SELF_CONTINUITY_SYSTEM_PROMPT, SELF_CONTINUITY_TOTAL_CHAR_LIMIT,
};
pub(crate) use self_model::estimate_self_model_chars;
pub(crate) use self_model::run_self_model_refresh_with_state;
pub use self_model::{
    render_self_model_block, run_self_model_refresh, SelfModel, SelfModelRefreshContext,
    SelfModelRefreshInput, SelfModelRefreshOutcome, SELF_MODEL_SYSTEM_PROMPT,
    SELF_MODEL_TOTAL_CHAR_LIMIT,
};
pub use self_runtime::{
    enqueue_self_runtime_idle_tick, enqueue_self_runtime_operator_request,
    enqueue_self_runtime_post_reply, idle_resource_pressure_blocks_run, plan_self_runtime,
    plan_self_runtime_with_pulse_state, plan_self_runtime_with_review_state, self_runtime_tick,
    AutonomyReviewChoice, AutonomyReviewContext, SelfRuntimeContext, SelfRuntimeDecision,
    SelfRuntimeExecutionPlanV1, SelfRuntimeInitialPlanningStateV1, SelfRuntimeJobPayload,
    SelfRuntimeOutcome, SelfRuntimePlannedEffectV1, SelfRuntimeTrigger,
    SubjectSoulRelationshipRuntimeReadStore, SELF_RUNTIME_CHANNEL, SELF_RUNTIME_SYSTEM_PROMPT,
};
pub use self_scope::{
    default_agent_subject_id, default_memory_space_id, primary_human_subject_id,
    relationship_scope, relationship_scope_id, resolve_relationship_id, system_governor_subject_id,
    MemorySpaceId, RelationshipId, RelationshipScope, SubjectId,
};
pub use self_state::{
    build_self_state, render_self_state_block, SelfAutonomyState, SelfAutonomyStatus,
    SelfInnerState, SelfMemoryGovernancePosture, SelfMemorySpaceActivity,
    SelfMemorySpaceBottleneck, SelfMemorySpacePressure, SelfMemorySpaceState, SelfState,
};
pub use session_summary_refresh::{
    fallback_session_summary, run_session_summary_refresh, should_refresh_session_summary,
    SessionSummaryRefreshContext, SessionSummaryRefreshOutcome,
};
pub(crate) use session_summary_refresh::{
    load_session_summary_snapshot, run_session_summary_refresh_with_snapshot,
};
pub(crate) use shared_factual_plane::{
    build_archive_reconcile_drafts, build_shared_factual_plane_snapshot,
    render_private_memory_boundary_block, render_shared_factual_plane_block,
};
pub use shared_factual_plane::{
    SharedFactualPlaneObservation, SharedFactualPlaneSnapshot, SharedFactualReconcileAction,
};
pub use shared_memory_governance::{
    plan_governed_shared_memory, plan_governed_shared_memory_in_space,
    SharedFactWriteGovernanceContext, SharedMemoryWriteAction, SharedMemoryWriteItemReport,
    SharedMemoryWriteOutcome, SharedMemoryWritePlan, SharedMemoryWriteReason,
    SharedMemoryWriteSource,
};
#[cfg(any(test, feature = "nonproduction-replay-harness"))]
pub(crate) use shared_memory_governance::{
    write_governed_shared_memory, write_governed_shared_memory_in_space,
};
pub(crate) use skill_routing::{route_long_term_draft, MemoryPlane};
pub use soul_aggregates::{
    SoulConstitutionalRootV1, SoulPulseStateV1, SubjectInwardRecordV1,
    SubjectRelationshipOverlayV1, SOUL_AGGREGATE_SCHEMA_VERSION,
    SOUL_CONSTITUTIONAL_ROOT_NAMESPACE, SUBJECT_INWARD_RECORD_NAMESPACE,
    SUBJECT_RELATIONSHIP_OVERLAY_NAMESPACE,
};
pub use soul_pulse::{
    advance_soul_pulse_l0_deterministic, assess_soul_pulse_signals, should_fire_soul_pulse_l1,
    should_fire_soul_pulse_l2_constitutional, SoulPulseL1InlinePatchV1,
    SoulPulseSignalAssessmentV1, ESP_L1_PULSE_TURN_INTERVAL,
};
pub(crate) use subject_shell::{compile_subject_shell, SubjectShell, SubjectShellCompileInput};
pub use subject_soul_provisioning::{
    canonical_relationship_source_revision_ref_v1, compile_subject_soul_founding_core,
    compile_subject_soul_relationship_runtime_view_v1, merge_subject_soul_source_lineage_v1,
    plan_relationship_source_control, plan_subject_soul_autonomous_cycle_v1,
    plan_subject_soul_generation_layer_delta_v1, plan_subject_soul_lifecycle_v1,
    plan_subject_soul_provision_v1, plan_subject_soul_relationship_projection_v1,
    plan_subject_soul_self_authored_revision_v1, plan_subject_soul_source_withdrawal_v1,
    rebase_subject_soul_safe_history_plan_v1, rebase_subject_soul_source_review_plan_v1,
    relationship_mental_privacy_ceiling_v1, relationship_soul_self_boundary_ceiling_v1,
    render_subject_soul_constitutional_block, source_governance_ledger_view_v1,
    subject_soul_autonomous_cycle_intent_digest_v1, subject_soul_generation_layer_intent_digest_v1,
    subject_soul_lifecycle_intent_digest_v1, subject_soul_provision_intent_digest_v1,
    subject_soul_self_authored_revision_intent_digest_v1, validate_relationship_source_post_image,
    validate_subject_soul_post_image, validate_subject_soul_review_boundaries_v1,
    HumanSoulLifecycleConfirmationV1, RelationshipAccessConstraintV1,
    RelationshipConstraintLatticeV1, RelationshipDisclosureCeilingV1,
    RelationshipSourceAuthorityKindV1, RelationshipSourceClausesV1,
    RelationshipSourceConstitutionV1, RelationshipSourceContributionV1,
    RelationshipSourceControlActionV1, RelationshipSourceControlAuthorityV1,
    RelationshipSourceControlContractErrorV1, RelationshipSourceControlErrorKeyV1,
    RelationshipSourceControlIntentActionV1, RelationshipSourceControlIntentV1,
    RelationshipSourceControlOutcomeV1, RelationshipSourceControlPlanV1,
    RelationshipSourceControlReportV1, RelationshipSourceControlResultV1,
    RelationshipSourceExpectedStateV1, RelationshipSourceProvenanceV1,
    RelationshipSourceReadRequestV1, RelationshipSourceReadSelectorV1,
    RelationshipSourceScopeManifestV1, RelationshipSourceStateV1,
    SubjectSoulAutonomousCycleIntentV1, SubjectSoulAutonomousCyclePlanV1,
    SubjectSoulAutonomousCyclePostImageV1, SubjectSoulAutonomousRevisionDeltaV1,
    SubjectSoulConstitutionalViewV1, SubjectSoulContractError, SubjectSoulContractResult,
    SubjectSoulDeniedRevisionV1, SubjectSoulExpectedStateV1, SubjectSoulFoundingCharterSeedV1,
    SubjectSoulGenerationLayerAuthorityV1, SubjectSoulGenerationLayerBasisV1,
    SubjectSoulGenerationLayerDeltaPlanV1, SubjectSoulGenerationLayerIntentV1,
    SubjectSoulGenerationLayerKindV1, SubjectSoulGenerationLayerMutationV1,
    SubjectSoulGenerationTombstoneV1, SubjectSoulLifecycleActionV1,
    SubjectSoulLifecycleAuthorityV1, SubjectSoulLifecycleErrorKey, SubjectSoulLifecycleHeadV1,
    SubjectSoulLifecycleMutationRequestV1, SubjectSoulLifecyclePlanV1, SubjectSoulLifecycleStateV1,
    SubjectSoulManifestAddressV1, SubjectSoulManifestOwnerRoleV1, SubjectSoulMutationOutcomeV1,
    SubjectSoulMutationReportV1, SubjectSoulOperatorSafeExportV1, SubjectSoulOwnedDocumentV1,
    SubjectSoulOwnerV1, SubjectSoulPendingSourceReviewV1, SubjectSoulProvisionIntentV1,
    SubjectSoulProvisionPlanV1, SubjectSoulReadOutcomeV1, SubjectSoulReadRequestV1,
    SubjectSoulReadSelectorV1, SubjectSoulReadViewV1, SubjectSoulRelationshipProjectionPlanV1,
    SubjectSoulRelationshipProjectionV1, SubjectSoulRelationshipRuntimeInputV1,
    SubjectSoulRelationshipRuntimeProjectionDispositionV1, SubjectSoulRelationshipRuntimeViewV1,
    SubjectSoulRetainedMaterialV1, SubjectSoulRevisionAddressBindingsV1,
    SubjectSoulRevisionEvidenceV1, SubjectSoulRevisionMaterialV1, SubjectSoulRevisionOriginV1,
    SubjectSoulRevisionProvenanceV1, SubjectSoulScopeManifestEntryV1, SubjectSoulScopeManifestV1,
    SubjectSoulSelfAuthoredCommitPlanV1, SubjectSoulSelfAuthoredPostImageAddressesV1,
    SubjectSoulSelfAuthoredRevisionBasisV1, SubjectSoulSourceAuthorityV1,
    SubjectSoulSourceReadAvailabilityV1, SubjectSoulSourceRefV1, SubjectSoulSourceReviewBasisV1,
    SubjectSoulSourceReviewStateV1, SubjectSoulSourceWithdrawalIntentV1,
    SubjectSoulTerminalActionV1, SubjectSoulTerminatedGenerationV1,
    SubjectSoulTranscriptSourceRefV1, SubjectSoulVerifiedSnapshotV1, VerifiedSubjectSoulReadViewV1,
    SUBJECT_SOUL_MAX_CLAUSES_PER_FIELD, SUBJECT_SOUL_MAX_CLAUSE_CHARS,
    SUBJECT_SOUL_MAX_SOURCE_LINEAGE, SUBJECT_SOUL_MAX_TOTAL_CHARS, SUBJECT_SOUL_SCHEMA_VERSION,
};
pub use subject_space::{
    SubjectContractValidation, SubjectDescriptor, SubjectKind, SubjectLifecycleState,
    SubjectRegistry, SubjectRelationshipEdge, SubjectRelationshipGraph, SubjectRelationshipKind,
    SubjectScopedRuntime, SubjectSoulBinding, SubjectSoulSurface, SubjectVisibility,
};
pub use subject_working_continuity::{
    distill_episodic_pulse_from_turn, effective_continuity_relationship_id,
    subject_working_continuity_key, ContinuityPulseKind, EpisodicContinuityPulseV1,
    SubjectWorkingContinuityV1, SystemEventWatermark, MAX_WORKING_CONTINUITY_PULSES_ESP,
    MAX_WORKING_CONTINUITY_PULSES_HOST, MAX_WORKING_CONTINUITY_SYSTEM_PULSES_ESP,
    MAX_WORKING_CONTINUITY_SYSTEM_PULSES_HOST, SUBJECT_WORKING_CONTINUITY_NAMESPACE,
    SUBJECT_WORKING_CONTINUITY_SCHEMA_VERSION,
};
pub(crate) use temperament_continuity::{
    build_temperament_continuity_refresh_input, run_temperament_continuity_refresh_with_state,
    TemperamentContinuityRefreshCandidate,
};
pub use temperament_continuity::{
    render_temperament_continuity_block, TemperamentContinuity,
    TemperamentContinuityRefreshOutcome, TEMPERAMENT_CONTINUITY_SYSTEM_CONTRACT,
    TEMPERAMENT_CONTINUITY_TOTAL_CHAR_LIMIT,
};
pub use transcript::compaction::{
    ConversationCompactionFold, ConversationCompactionModel, MemoryConversationCompactionReport,
    MemoryConversationCompactionRequest, TranscriptCompactionCheckpoint,
};
pub use transcript::{
    admit_text_body, admit_tool_payload, admit_turn_items_batch,
    build_interrupted_orphan_tool_results, build_interrupted_orphan_tool_results_with_items,
    build_settled_summary_from_items, canonical_turn_to_v33_records,
    compute_canonical_turn_digest_v3, filter_host_refs_for_transcript_view,
    head_tail_utf8_truncate, map_header_perception_uses_to_canonical, project_settled_turn_record,
    settle_turn_header, strip_assistant_reasoning_tags, synthesize_transcript_item_id,
    transcript_blob_storage_key, transcript_cursor_governance_context_digest,
    transcript_message_is_query_index_eligible, utf8_preview_prefix, ActorAttribution,
    AdmittedBatchResult, AdmittedItemBundle, AppendTurnItemsIntent, AssistantItemBody,
    BeginTurnIntent, CanonicalTurnAppendIntent, CanonicalTurnCommitmentV1,
    CanonicalTurnMessageCommitmentV1, CanonicalTurnTranscriptCommitReport,
    ConversationCatalogCandidatePage, ConversationCatalogEntry, ConversationCatalogHead,
    ConversationCatalogPage, ConversationCatalogPreview, ConversationKey,
    ConversationLifecycleState, ConversationMeta, ConversationTranscriptStore,
    CreateConversationIntent, DerivedMemoryPlane, DerivedMemoryRef, ExternalContentCategoryV1,
    ExternalContentCompletenessV1, FinishTurnIntent, HostOpaqueRef, HostRefRelation,
    HostRefVisibility, NormalizedTranscriptSearchQueryV1, PayloadRef, PerceptionReplayOwnerV1,
    PerceptionReplyEvidenceV1, PreparedBlobWrite, ReadTranscriptBlobQuery,
    RedactedTranscriptAssistantMessage, RedactedTranscriptMessage, RedactedTranscriptSlice,
    RedactedTranscriptTurn, StaleOpenTurnPolicy, SystemEventItemBody, TextBodyRef,
    ToolCallItemBody, ToolResultItemBody, ToolResultOutcome, TranscriptActivityBucket,
    TranscriptActivityCandidate, TranscriptActivityCandidateBucket,
    TranscriptActivityCandidateReport, TranscriptActivityQuery, TranscriptActivityReport,
    TranscriptAnchor, TranscriptAppendIntent, TranscriptAssistantMessageRecord,
    TranscriptAttachmentKind, TranscriptAttachmentRef, TranscriptAttachmentStorage,
    TranscriptAttrEnvelope, TranscriptAttrGovernance, TranscriptAttrLink,
    TranscriptAttrRedactionPolicy, TranscriptAttrScope, TranscriptAttrSource,
    TranscriptAttrSourceKind, TranscriptAttrTarget, TranscriptAttrValueKind,
    TranscriptAttrWriteRejection, TranscriptAttrWriteReport, TranscriptBlobContent,
    TranscriptBlobSlot, TranscriptCatalogDisclosure, TranscriptCatalogLifecycle,
    TranscriptCatalogQuery, TranscriptCommitReport, TranscriptConversationAlias,
    TranscriptCursorDisclosurePolicyV1, TranscriptCursorOperationKind, TranscriptEvidenceRef,
    TranscriptExternalContentManifestV1, TranscriptExternalContentUseV1, TranscriptItemCursor,
    TranscriptItemInput, TranscriptItemPage, TranscriptItemPayload, TranscriptItemRecord,
    TranscriptItemRef, TranscriptLifecycleAggregate, TranscriptLifecycleGranularity,
    TranscriptLifecycleReport, TranscriptLifecycleRequest, TranscriptLifecycleState,
    TranscriptLifecycleStats, TranscriptLifecycleTransition, TranscriptLocator,
    TranscriptMessageRecord, TranscriptPerceptionItemUse, TranscriptPerceptionSourceUseV1,
    TranscriptQueryCursor, TranscriptRedactionReason, TranscriptRedactionReportItem,
    TranscriptRedactionState, TranscriptRepairInspection, TranscriptRepairIssue,
    TranscriptRepairIssueKind, TranscriptRepairReport, TranscriptReplayAudit, TranscriptReplayView,
    TranscriptSearchCandidate, TranscriptSearchCandidatePage, TranscriptSearchExcerpt,
    TranscriptSearchHit, TranscriptSearchLifecycle, TranscriptSearchNormalizerV1,
    TranscriptSearchPage, TranscriptSearchQuery, TranscriptSearchScope, TranscriptSearchSort,
    TranscriptSessionSlice, TranscriptTextHighlight, TranscriptTimelineAnchor,
    TranscriptTimelineCandidatePage, TranscriptTimelinePage, TranscriptTimelineQuery,
    TranscriptTurnCursor, TranscriptTurnHeader, TranscriptTurnMessageRefV1, TranscriptTurnPage,
    TranscriptTurnRecord, TranscriptTurnRecordAttachments, TranscriptTurnSettledSummaryV1,
    TranscriptTurnView, TranscriptUtcRange, TurnExecutionObservation,
    TurnExecutionObservationQuery, TurnExecutionObservationView, TurnPhase, TurnTerminalStatus,
    UpdateConversationMetaIntent, UserItemBody, WorkMilestoneItemBody, WorkMilestonePhase,
    EMPTY_TEXT_SHA256_HEX, MAX_CONVERSATION_TITLE_BYTES, MAX_TEXT_PREVIEW_BYTES,
    MAX_TRANSCRIPT_ACTIVITY_BUCKETS, MAX_TRANSCRIPT_INDEX_TERMS_HARD_CEILING,
    MAX_TRANSCRIPT_QUERY_CURSOR_BYTES, MAX_TRANSCRIPT_SEARCH_EXCERPT_CHARS,
    MAX_TRANSCRIPT_SEARCH_QUERY_BYTES, MAX_TRANSCRIPT_SEARCH_QUERY_CHARS,
    MAX_TRANSCRIPT_SEARCH_TERMS, RAW_DELETED_ASSISTANT_PLACEHOLDER,
    TRANSCRIPT_CURSOR_DISCLOSURE_POLICY_SCHEMA_V1,
};
pub use turn_commit::{
    canonical_turn_learning_digest, commit_canonical_turn_delta_with_transcript,
    plan_canonical_turn_delta_with_transcript, prepare_canonical_turn_session_commit,
    protocol_window_user_delta, validate_tool_observation_identities, AssistantMessageSettlement,
    CanonicalTurnDelta, CanonicalTurnTranscriptCommitOptions, CanonicalTurnTranscriptCommitPlan,
    CommittedSessionMessage, ConversationScope, MemoryEvidenceAuthority, MemoryTurnDeliveryStatus,
    MemoryTurnProtocol, MemoryTurnSource, SessionTurnCommitReport, ToolObservationDigest,
    TranscriptAssistantMessage, TranscriptInputMessage,
};
pub use turn_continuity_evidence::{
    TurnContinuityEvidence, TurnContinuityEvidenceStore, REL_PATH_TURN_CONTINUITY_EVIDENCE,
    TURN_CONTINUITY_EVIDENCE_HISTORY_MAX_ITEMS,
};
pub use turn_ledger::{
    build_turn_ledger_start, build_turn_persona_disclosure_ledger,
    build_turn_persona_priority_ledger, normalize_turn_observation_text,
    normalize_turn_persona_scope, normalize_turn_persona_targets, normalize_turn_preview,
    normalize_turn_reason, normalize_turn_subject_state_summary, normalize_turn_subject_state_text,
    render_turn_adversarial_arena_ledger_block, render_turn_counterfactual_ledger_block,
    render_turn_observation_ledger_block, render_turn_persona_ledger_block,
    render_turn_reasoning_intent_ledger_block, turn_ledger_observed_at_ms,
    TurnAdversarialArenaClaimLedger, TurnAdversarialArenaLedger, TurnBlockerLedger,
    TurnCounterfactualBranchLedger, TurnCounterfactualLedger, TurnCounterfactualSnapshotLedger,
    TurnDeliberationClass, TurnDeliveryLedger, TurnExecutionClass, TurnLedger, TurnLedgerStatus,
    TurnLedgerStore, TurnModeSnapshotLedger, TurnObservationLedger, TurnPersonaDisclosureLedger,
    TurnPersonaLedger, TurnPersonaPressureLevel, TurnPersonaPriorityLedger,
    TurnPersonaReviewLedger, TurnReasoningIntentLedger, TurnSoulFeedbackLedger,
    TurnSoulInitiativeLedger, TurnSoulReplyLedger, TurnSoulStrategyLedger, TurnSubjectStateLedger,
    TurnToolPathLedger, VolatileTurnLedgerStore, REL_PATH_TURN_LEDGERS,
    REL_PATH_TURN_LEDGER_HISTORY,
};
pub use turn_persona_learning::{
    GovernedTurnPersonaEvidenceV1, PersonaObservationRefV1, SoulTurnSourceAdmissionV1,
    SoulTurnSourcePurposeV1, TurnPersonaInterpretationScopeV1, TurnPersonaInterpretationV1,
    VisualPersonaObservationV1, MAX_PERSONA_INTERPRETATION_BYTES,
    MAX_PERSONA_OBSERVATION_QUOTE_BYTES, MAX_PERSONA_OBSERVATION_REFS,
};
pub use visual_long_term::{plan_visual_long_term_draft, VisualLongTermDraft};
pub use work_continuity::{
    build_work_continuity_record, render_work_continuity_block, WorkContinuityRecord,
    MAX_WORK_CONTINUITY_BLOCK_LEN,
};
pub(crate) use world_sense::run_world_sense_refresh_with_state;
pub use world_sense::{
    build_world_snapshot, render_world_sense_block, render_world_snapshot_block,
    run_world_sense_refresh, world_snapshot_fingerprint, HostEnvironmentSnapshot, WorldSense,
    WorldSenseRefreshContext, WorldSenseRefreshInput, WorldSenseRefreshOutcome, WorldSnapshot,
    WorldSnapshotContext, WORLD_SENSE_SYSTEM_PROMPT, WORLD_SENSE_TOTAL_CHAR_LIMIT,
};
pub(crate) use world_sense::{
    build_world_snapshot_from_commitments, load_world_snapshot_reminders, load_world_snapshot_tasks,
};
pub use write_candidate::{
    govern_write_candidates, validate_write_candidate_identities, MemoryCandidateContent,
    MemoryCandidateSemanticDecision, MemoryCandidateSemanticJudgment, MemoryCandidateTarget,
    MemoryWriteCandidate,
};
pub(crate) use write_coordination::whole_record_lease_advanced;

/// 单条会话消息最大长度（role + content 序列化后）。实现应拒绝超长单条。
/// Physical protocol-level anti-OOM ceiling aligned with the highest DevFull profile (2 MiB).
/// Per-profile limits are governed strictly by `ProfileBudget::transcript_governance_budget`.
pub const MAX_TRANSCRIPT_PROTOCOL_BODY_BYTES: usize = 2 * 1024 * 1024;
/// 单会话最大条数（ring 上界）。超过时实现应淘汰最旧再追加。
pub const MAX_SESSION_ENTRIES: usize = 128;

/// 相对路径（实现需拼接 storage_BASE）：MEMORY 文件。
pub const REL_PATH_MEMORY: &str = "memory/MEMORY.md";
/// 相对路径：每日笔记目录。
pub const REL_PATH_DAILY_DIR: &str = "memory/daily";
/// 相对路径：会话文件所在目录（文件名为 {chat_id}.jsonl）。短路径以满足 ESP-IDF VFS 路径长度上限（约 64 字符）。
pub const REL_PATH_SESSIONS_DIR: &str = "s";
/// 相对路径：HEARTBEAT 待办文件（与 memory 目录约定一致）。
pub const REL_PATH_HEARTBEAT: &str = "memory/HEARTBEAT.md";
/// 相对路径：待重试消息（低内存且队列满时落盘，单条 PcMsg JSON）。
pub const REL_PATH_PENDING_RETRY: &str = "memory/pending_retry.json";
/// 相对路径：重要消息偏移（截断时优先保留）；单 chat 单 offset。
pub const REL_PATH_IMPORTANT_MESSAGE: &str = "memory/important_message.json";
/// 相对路径：会话摘要（单文件 JSON，chat_id -> { summary, last_summary_at_count }）。
pub const REL_PATH_SESSION_SUMMARIES: &str = "memory/session_summaries.json";
/// 相对路径：Self Model（单文件 JSON，chat_id -> private subjective continuity）。
pub const REL_PATH_SELF_MODELS: &str = "memory/self_models.json";
/// 相对路径：World Sense（单文件 JSON，chat_id -> outer situational layer）。
pub const REL_PATH_WORLD_SENSE: &str = "memory/world_sense.json";
/// 相对路径：Outer Voice（单文件 JSON，chat_id -> outward expression layer）。
pub const REL_PATH_OUTER_VOICES: &str = "memory/outer_voices.json";
/// 相对路径：Autonomy Strategy（单文件 JSON，chat_id -> model-managed autonomy policy）。
pub const REL_PATH_AUTONOMY_STRATEGIES: &str = "memory/autonomy_strategies.json";
/// 相对路径：Inner Life（单文件 JSON，chat_id -> active subjective inward layer）。
pub const REL_PATH_INNER_LIFE: &str = "memory/inner_life.json";
/// 相对路径：Self Continuity（单文件 JSON，chat_id -> continuity + runtime anchors）。
pub const REL_PATH_SELF_CONTINUITIES: &str = "memory/self_continuities.json";
/// 相对路径：Felt Significance（单文件 JSON，scope/chat scoped key -> subjective weight）。
pub const REL_PATH_FELT_SIGNIFICANCES: &str = "memory/felt_significances.json";
/// 相对路径：Temperament Continuity（单文件 JSON，scope/chat scoped key -> durable inertia）。
pub const REL_PATH_TEMPERAMENT_CONTINUITIES: &str = "memory/temperament_continuities.json";
/// 相对路径：Inner Conflict（单文件 JSON，scope/chat scoped key -> bounded unresolved tension）。
pub const REL_PATH_INNER_CONFLICTS: &str = "memory/inner_conflicts.json";
/// 相对路径：Self-Authored Core（单文件 JSON，scope_id -> persistent board-level self core）。
pub const REL_PATH_SELF_AUTHORED_CORES: &str = "memory/self_authored_cores.json";
/// 相对路径：Self-Authored Core 修订账本（单文件 JSON，scope_id -> versioned revision ledger）。
pub const REL_PATH_CORE_REVISION_LEDGERS: &str = "memory/core_revision_ledgers.json";
/// 相对路径：私有工作区（单文件 JSON，chat_id -> typed private docs workspace）。
pub const REL_PATH_PRIVATE_DOC_WORKSPACES: &str = "memory/private_doc_workspaces.json";
/// 相对路径：私有花园索引（单文件 JSON，chat_id -> free-form garden doc metadata）。
pub const REL_PATH_PRIVATE_GARDEN_INDEX: &str = "memory/private_garden_index.json";
/// 相对路径：私有花园正文目录（chat_id 子目录下存自由文档）。
pub const REL_PATH_PRIVATE_GARDEN_DIR: &str = "memory/private_garden";

/// 会话摘要存储。由 agent 程序性摘要写入；build_context 将 get 到的摘要注入 messages 首条。实现方按 SESSION_SUMMARY_MAX_LEN 截断。
pub trait SessionSummaryStore: Send + Sync {
    fn get(&self, chat_id: &str) -> Result<Option<String>>;
    fn set(&self, chat_id: &str, summary: &str) -> Result<()>;
    /// 带 message_count 的 set；实现方同时记录当时的会话消息条数。
    fn set_with_count(&self, chat_id: &str, summary: &str, _message_count: usize) -> Result<()> {
        self.set(chat_id, summary)
    }
    /// 获取摘要及其对应的 message_count；返回 (summary, last_message_count)。
    fn get_with_count(&self, chat_id: &str) -> Result<Option<(String, usize)>> {
        self.get(chat_id).map(|opt| opt.map(|s| (s, 0)))
    }
}

/// Self Model 存储。保存每个 chat 的私有主观连续性层，不与事实层混写。
pub trait SelfModelStore: Send + Sync {
    fn get(&self, chat_id: &str) -> Result<Option<SelfModel>>;
    fn set(&self, chat_id: &str, model: &SelfModel) -> Result<()>;
    fn clear(&self, chat_id: &str) -> Result<()>;
}

/// Self-Authored Core 存储。保存板级主体可跨 chat 继承的稳定自我核心。
pub trait SelfAuthoredCoreStore: Send + Sync {
    fn get(&self, scope_id: &str) -> Result<Option<SelfAuthoredCore>>;
    fn set(&self, scope_id: &str, core: &SelfAuthoredCore) -> Result<()>;
    fn clear(&self, scope_id: &str) -> Result<()>;
}

/// Self-Authored Core 修订账本存储。保存板级主体的修订候选、裁决结果与版本晋升轨迹。
pub trait CoreRevisionLedgerStore: Send + Sync {
    fn get(&self, scope_id: &str) -> Result<Option<CoreRevisionLedger>>;
    fn set(&self, scope_id: &str, ledger: &CoreRevisionLedger) -> Result<()>;
    fn clear(&self, scope_id: &str) -> Result<()>;
}

/// LLM 世界感知层。保存模型自己压缩的外部处境感觉。
pub trait WorldSenseStore: Send + Sync {
    fn get(&self, chat_id: &str) -> Result<Option<WorldSense>>;
    fn set(&self, chat_id: &str, world_sense: &WorldSense) -> Result<()>;
    fn clear(&self, chat_id: &str) -> Result<()>;
}

/// LLM 外在表达层。保存近期对外说话方式与表达姿态。
pub trait OuterVoiceStore: Send + Sync {
    fn get(&self, chat_id: &str) -> Result<Option<OuterVoice>>;
    fn set(&self, chat_id: &str, outer_voice: &OuterVoice) -> Result<()>;
    fn clear(&self, chat_id: &str) -> Result<()>;
}

/// LLM 自治策略层。保存模型自己维护的近期自治方针与空闲节奏。
pub trait AutonomyStrategyStore: Send + Sync {
    fn get(&self, chat_id: &str) -> Result<Option<AutonomyStrategy>>;
    fn set(&self, chat_id: &str, strategy: &AutonomyStrategy) -> Result<()>;
    fn clear(&self, chat_id: &str) -> Result<()>;
}

/// LLM 内心活动层。保存主观、可波动的私有内在状态。
pub trait InnerLifeStore: Send + Sync {
    fn get(&self, chat_id: &str) -> Result<Option<InnerLife>>;
    fn set(&self, chat_id: &str, inner_life: &InnerLife) -> Result<()>;
    fn clear(&self, chat_id: &str) -> Result<()>;
}

/// LLM 自我连续性层。保存“还是我”的桥梁与自治调度锚点。
pub trait SelfContinuityStore: Send + Sync {
    fn get(&self, chat_id: &str) -> Result<Option<SelfContinuity>>;
    fn set(&self, chat_id: &str, continuity: &SelfContinuity) -> Result<()>;
    fn clear(&self, chat_id: &str) -> Result<()>;
}

/// Felt Significance 存储。保存 scope/chat scoped key 的当前主观重量层。
pub trait FeltSignificanceStore: Send + Sync {
    fn get(&self, scope_id: &str) -> Result<Option<FeltSignificance>>;
    fn set(&self, scope_id: &str, significance: &FeltSignificance) -> Result<()>;
    fn clear(&self, scope_id: &str) -> Result<()>;
}

/// Temperament Continuity 存储。保存 scope/chat scoped key 的长期行为惯性层。
pub trait TemperamentContinuityStore: Send + Sync {
    fn get(&self, scope_id: &str) -> Result<Option<TemperamentContinuity>>;
    fn set(&self, scope_id: &str, continuity: &TemperamentContinuity) -> Result<()>;
    fn clear(&self, scope_id: &str) -> Result<()>;
}

/// Inner Conflict 存储。保存 scope/chat scoped key 的有界未决内在拉扯。
pub trait InnerConflictStore: Send + Sync {
    fn get(&self, scope_id: &str) -> Result<Option<InnerConflict>>;
    fn set(&self, scope_id: &str, conflict: &InnerConflict) -> Result<()>;
    fn clear(&self, scope_id: &str) -> Result<()>;
}

/// LLM 私有文档工作区。仅保存主观内部文档，不回写共享事实层。
pub trait PrivateDocStore: Send + Sync {
    fn get(&self, mounted_subject_id: &str) -> Result<Option<PrivateDocWorkspace>>;
    fn set(&self, mounted_subject_id: &str, workspace: &PrivateDocWorkspace) -> Result<()>;
    fn clear(&self, mounted_subject_id: &str) -> Result<()>;
}

/// LLM 私有花园。自由文档工作区，仍由程序保证 mounted-subject scope / 路径合法 / 配额。
pub trait PrivateGardenStore: Send + Sync {
    fn list(&self, mounted_subject_id: &str, limit: usize) -> Result<Vec<PrivateGardenDocRecord>>;
    fn read(&self, mounted_subject_id: &str, doc_path: &str) -> Result<Option<PrivateGardenDoc>>;
    fn write(
        &self,
        mounted_subject_id: &str,
        doc_path: &str,
        content: &str,
        now_secs: u64,
    ) -> Result<PrivateGardenDocRecord>;
    fn move_doc(
        &self,
        mounted_subject_id: &str,
        from_path: &str,
        to_path: &str,
        now_secs: u64,
    ) -> Result<Option<PrivateGardenDocRecord>>;
    fn delete(&self, mounted_subject_id: &str, doc_path: &str) -> Result<bool>;
}

/// 重要消息存储。offset_from_end=1 表示最后一条 user 消息。供 build_context 截断时优先保留。
pub trait ImportantMessageStore: Send + Sync {
    fn set_important_offset_from_end(&self, chat_id: &str, offset_from_end: u32) -> Result<()>;
    fn get_important_offset(&self, chat_id: &str) -> Result<Option<u32>>;
    fn clear_important(&self, chat_id: &str) -> Result<()>;
}

/// 到点提醒存储。持久条目带稳定 id 与可选 calendar link；到期投递必须先非破坏性 list，成功入队后再按快照 delete。
/// 条目数/context 长度上界见 constants::REMIND_AT_*，字段规范见 `crate::reminder::ReminderItem`。
pub trait RemindAtStore: Send + Sync {
    fn get(
        &self,
        channel: &str,
        chat_id: &str,
        id: &str,
    ) -> Result<Option<crate::reminder::ReminderItem>>;
    fn upsert(&self, reminder: &crate::reminder::ReminderItem) -> Result<()>;
    fn delete(&self, channel: &str, chat_id: &str, id: &str) -> Result<bool>;
    /// 非破坏性列出最早到期提醒；用于成功投递 system inbound 后再显式删除。
    fn list_due(
        &self,
        now_unix_secs: u64,
        limit: usize,
    ) -> Result<Vec<crate::reminder::ReminderItem>>;
    /// 删除仍与投递快照一致的 due reminder；若用户已更新同 id 条目则不得删除。
    fn delete_due(&self, reminder: &crate::reminder::ReminderItem) -> Result<bool>;
    /// 返回下一条提醒的最早触发时间；无待触发项则返回 Ok(None)。
    fn next_due_at(&self) -> Result<Option<u64>> {
        Ok(None)
    }
    /// 查询当前会话未到点提醒，按 at 升序返回，limit 由调用方控制。
    fn list_upcoming(
        &self,
        channel: &str,
        chat_id: &str,
        now_unix_secs: u64,
        limit: usize,
    ) -> Result<Vec<crate::reminder::ReminderItem>>;
}

/// 情绪信号存储。本轮模型输出带 \[SIGNAL:comfort\] 时 set，下一轮 build_context 时 get_then_clear 注入 system 后清除。
pub trait EmotionSignalStore: Send + Sync {
    fn set(&self, chat_id: &str, signal: &str) -> Result<()>;
    fn get_then_clear(&self, chat_id: &str) -> Result<Option<String>>;
}

/// 内存实现的 EmotionSignalStore；无持久化。
pub struct MemoryEmotionSignalStore(std::sync::Mutex<std::collections::BTreeMap<String, String>>);

impl MemoryEmotionSignalStore {
    pub fn new() -> Self {
        Self(std::sync::Mutex::new(std::collections::BTreeMap::new()))
    }
}

impl Default for MemoryEmotionSignalStore {
    fn default() -> Self {
        Self::new()
    }
}

impl EmotionSignalStore for MemoryEmotionSignalStore {
    fn set(&self, chat_id: &str, signal: &str) -> Result<()> {
        self.0
            .lock()
            .map_err(|e| crate::error::Error::Other {
                source: Box::new(std::io::Error::other(e.to_string())),
                stage: "emotion_signal_set",
            })?
            .insert(chat_id.to_string(), signal.to_string());
        Ok(())
    }

    fn get_then_clear(&self, chat_id: &str) -> Result<Option<String>> {
        Ok(self
            .0
            .lock()
            .map_err(|e: std::sync::PoisonError<_>| crate::error::Error::Other {
                source: Box::new(std::io::Error::other(e.to_string())),
                stage: "emotion_signal_get",
            })?
            .remove(chat_id))
    }
}

/// 待重试消息存储。实现由 platform 注入（如 StoragePendingRetryStore）。低内存且入队满时落盘，启动或循环前取回重试。
pub trait PendingRetryStore: Send + Sync {
    fn save_pending_retry(&self, msg: &PcMsg) -> Result<()>;
    fn load_pending_retry(&self) -> Result<Option<PcMsg>>;
    fn clear_pending_retry(&self) -> Result<()>;
}

/// 长期记忆与每日笔记存储。实现由 platform 注入（如 StorageMemoryStore）。
pub trait MemoryStore: Send + Sync {
    fn get_memory(&self) -> Result<String>;
    fn set_memory(&self, content: &str) -> Result<()>;
    /// 最近 N 条每日笔记的文件名（如 YYYY-MM-DD.md），按名称降序（最新在前）。
    fn list_daily_note_names(&self, recent_n: usize) -> Result<Vec<String>>;
    fn get_daily_note(&self, name: &str) -> Result<String>;
    fn write_daily_note(&self, name: &str, content: &str) -> Result<()>;
}

/// 会话单条消息，JSONL 行格式必须带消息主键、时间和宿主内发言者元数据。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMessage {
    pub message_id: String,
    pub role: String,
    pub content: String,
    pub observed_at: u64,
    pub created_at: u64,
    pub speaker_id: String,
    pub speaker_kind: String,
}

impl SessionMessage {
    pub fn new(
        message_id: impl Into<String>,
        role: impl Into<String>,
        content: impl Into<String>,
        observed_at: u64,
        created_at: u64,
        speaker_id: impl Into<String>,
        speaker_kind: impl Into<String>,
    ) -> Self {
        Self {
            message_id: message_id.into(),
            role: role.into(),
            content: content.into(),
            observed_at,
            created_at,
            speaker_id: speaker_id.into(),
            speaker_kind: speaker_kind.into(),
        }
    }

    pub fn synthetic(role: impl Into<String>, content: impl Into<String>) -> Self {
        let role = role.into();
        let content = content.into();
        let (speaker_id, speaker_kind) = default_session_speaker_for_role(&role);
        Self::new(
            synthesize_session_message_id("synthetic", &role, &content, 1),
            role,
            content,
            0,
            0,
            speaker_id,
            speaker_kind,
        )
    }
}

pub fn default_session_speaker_for_role(role: &str) -> (String, String) {
    match role {
        "user" => ("user".to_string(), "human".to_string()),
        "assistant" => ("assistant".to_string(), "llm_agent".to_string()),
        "system" => ("system".to_string(), "system".to_string()),
        "tool" => ("tool".to_string(), "tool".to_string()),
        other if !other.trim().is_empty() => (other.to_string(), "external".to_string()),
        _ => ("unknown".to_string(), "unknown".to_string()),
    }
}

/// 带稳定 message_id 的会话消息记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionMessageRecord {
    pub message_id: String,
    pub role: String,
    pub content: String,
    pub observed_at: u64,
    pub created_at: u64,
    pub speaker_id: String,
    pub speaker_kind: String,
    pub transcript_ref: Option<transcript::TranscriptEvidenceRef>,
    /// Exact perception episodes inherited by this message, including replayed sources.
    pub perception_sources: Vec<PerceptionEpisodeSourceRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionMessageReplayLineage {
    pub message_id: String,
    pub transcript_ref: Option<TranscriptEvidenceRef>,
    pub perception_sources: Vec<PerceptionEpisodeSourceRef>,
}

impl SessionMessageReplayLineage {
    pub fn from_record(record: &SessionMessageRecord) -> Result<Self> {
        if record.message_id.is_empty()
            || record.transcript_ref.as_ref().is_some_and(|reference| {
                reference.message_id.as_deref() != Some(record.message_id.as_str())
            })
        {
            return Err(crate::error::Error::config(
                "session_message_replay_lineage",
                "transcript reference must identify the exact message",
            ));
        }
        let mut sources = record.perception_sources.clone();
        for source in &sources {
            source.validate_contract()?;
            if record.transcript_ref.as_ref().is_some_and(|reference| {
                reference.memory_space_id != source.memory_space_id
                    || reference.subject_id.as_deref() != Some(source.subject_id.as_str())
            }) {
                return Err(crate::error::Error::config(
                    "session_message_replay_lineage",
                    "perception source escapes the transcript subject or space",
                ));
            }
        }
        sources.compact_sort();
        sources.dedup();
        Ok(Self {
            message_id: record.message_id.clone(),
            transcript_ref: record.transcript_ref.clone(),
            perception_sources: sources,
        })
    }
}

impl SessionMessageRecord {
    pub fn replay_lineage(&self) -> Result<SessionMessageReplayLineage> {
        SessionMessageReplayLineage::from_record(self)
    }

    pub fn into_message(self) -> SessionMessage {
        SessionMessage {
            message_id: self.message_id,
            role: self.role,
            content: self.content,
            observed_at: self.observed_at,
            created_at: self.created_at,
            speaker_id: self.speaker_id,
            speaker_kind: self.speaker_kind,
        }
    }

    pub fn as_message(&self) -> SessionMessage {
        SessionMessage {
            message_id: self.message_id.clone(),
            role: self.role.clone(),
            content: self.content.clone(),
            observed_at: self.observed_at,
            created_at: self.created_at,
            speaker_id: self.speaker_id.clone(),
            speaker_kind: self.speaker_kind.clone(),
        }
    }
}

impl From<SessionMessage> for SessionMessageRecord {
    fn from(message: SessionMessage) -> Self {
        Self {
            message_id: message.message_id,
            role: message.role,
            content: message.content,
            observed_at: message.observed_at,
            created_at: message.created_at,
            speaker_id: message.speaker_id,
            speaker_kind: message.speaker_kind,
            transcript_ref: None,
            perception_sources: Vec::new(),
        }
    }
}

#[cfg(test)]
mod session_replay_lineage_tests {
    use super::*;

    #[test]
    fn record_lineage_requires_exact_message_and_subject() {
        let mut record =
            SessionMessageRecord::from(SessionMessage::synthetic("assistant", "saw red"));
        record.transcript_ref = Some(TranscriptEvidenceRef {
            canonical_turn_digest: None,
            memory_space_id: "space".into(),
            channel_id: "local".into(),
            conversation_id: "conversation".into(),
            turn_id: "turn".into(),
            message_id: Some(record.message_id.clone()),
            subject_id: Some("soul".into()),
            authority: Some(MemoryEvidenceAuthority::AssistantUtterance),
        });
        let source = PerceptionEpisodeSourceRef {
            memory_space_id: "space".into(),
            subject_id: "soul".into(),
            relationship_id: None,
            source: PerceptionSourceKey {
                subject_incarnation: 1,
                host_id: "host".into(),
                device_id: Some("device".into()),
                source_id: "eye".into(),
                source_generation: 1,
            },
            revoke_epoch: 0,
            episode_id: "episode".into(),
            content_digest: format!("sha256:{}", "a".repeat(64)),
        };
        record.perception_sources = vec![source.clone(), source];
        let lineage = record.replay_lineage().unwrap();
        assert_eq!(lineage.perception_sources.len(), 1);
        assert_eq!(lineage.message_id, record.message_id);
        record.transcript_ref.as_mut().unwrap().message_id = Some("different".into());
        assert!(record.replay_lineage().is_err());
        record.transcript_ref.as_mut().unwrap().message_id = Some(record.message_id.clone());
        record.perception_sources[0].subject_id = "other".into();
        assert!(record.replay_lineage().is_err());
    }
}

const SESSION_MESSAGE_ID_FNV_OFFSET: u64 = 0xcbf29ce484222325;
const SESSION_MESSAGE_ID_FNV_PRIME: u64 = 0x100000001b3;

fn session_message_id_hash_update(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(SESSION_MESSAGE_ID_FNV_PRIME);
    }
}

pub(crate) fn synthesize_session_message_id(
    chat_id: &str,
    role: &str,
    content: &str,
    occurrence: u32,
) -> String {
    let mut hash = SESSION_MESSAGE_ID_FNV_OFFSET;
    session_message_id_hash_update(&mut hash, chat_id.as_bytes());
    session_message_id_hash_update(&mut hash, &[0]);
    session_message_id_hash_update(&mut hash, role.as_bytes());
    session_message_id_hash_update(&mut hash, &[0]);
    session_message_id_hash_update(&mut hash, content.as_bytes());
    session_message_id_hash_update(&mut hash, &[0]);
    session_message_id_hash_update(&mut hash, &occurrence.to_le_bytes());
    format!("msg_{hash:016x}")
}

pub(crate) fn synthesize_session_message_records(
    _chat_id: &str,
    messages: Vec<SessionMessage>,
) -> Vec<SessionMessageRecord> {
    messages
        .into_iter()
        .map(SessionMessageRecord::from)
        .collect()
}

/// A chat alias and, when provided by a mounted store, its exact transcript address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveChatCandidate {
    pub chat_id: String,
    pub conversation: Option<ConversationKey>,
}

/// A visible archive message carries the chat that produced its source turn.
pub struct ArchiveSessionMessage {
    pub chat_id: String,
    pub message: SessionMessageRecord,
}

/// 按 chat_id 的会话存储。实现由 platform 注入（如 StorageSessionStore）。
pub trait SessionStore: Send + Sync {
    fn append(&self, chat_id: &str, role: &str, content: &str) -> Result<()>;
    /// 批量追加多条消息；默认逐条 `append`。实现可覆写为单锁/单次 fsync 的热路径优化。
    fn append_batch(&self, chat_id: &str, messages: &[SessionMessage]) -> Result<()> {
        for message in messages {
            self.append(chat_id, &message.role, &message.content)?;
        }
        Ok(())
    }
    fn load_recent(&self, chat_id: &str, n: usize) -> Result<Vec<SessionMessage>>;
    /// 返回最近 N 条消息及其稳定 message_id。
    fn load_recent_records(&self, chat_id: &str, n: usize) -> Result<Vec<SessionMessageRecord>> {
        self.load_recent(chat_id, n)
            .map(|messages| synthesize_session_message_records(chat_id, messages))
    }
    /// 返回当前会话消息条数（不含可选头注释）。默认实现回退到 `load_recent(MAX_SESSION_ENTRIES)`。
    /// Implementations should override with an O(file-scan) fast path when possible.
    fn message_count(&self, chat_id: &str) -> Result<usize> {
        self.load_recent(chat_id, MAX_SESSION_ENTRIES)
            .map(|v| v.len())
    }
    fn clear(&self, chat_id: &str) -> Result<()>;
    /// 列举所有会话的 chat_id（如 sessions 目录下 *.jsonl 文件名去掉后缀）。用于 GET /api/sessions。
    fn list_chat_ids(&self) -> Result<Vec<String>>;
    /// Candidate chats for archival recall. The operator directory remains independently pageable.
    fn archive_candidate_chats(&self) -> Result<Vec<ArchiveChatCandidate>> {
        self.list_chat_ids()?
            .into_iter()
            .map(|chat| self.archive_chat_for_id(&chat))
            .collect()
    }
    fn archive_chat_for_id(&self, chat_id: &str) -> Result<ArchiveChatCandidate> {
        Ok(ArchiveChatCandidate {
            chat_id: chat_id.to_owned(),
            conversation: None,
        })
    }
    fn load_archive_messages(
        &self,
        chat: &ArchiveChatCandidate,
        limit: usize,
    ) -> Result<Vec<ArchiveSessionMessage>> {
        Ok(self
            .load_recent_records(&chat.chat_id, limit)?
            .into_iter()
            .map(|message| ArchiveSessionMessage {
                chat_id: chat.chat_id.clone(),
                message,
            })
            .collect())
    }
    fn archive_candidate_chat_limit(&self) -> Option<usize> {
        None
    }
    /// Only a reader whose archive sources are the configured local files may use
    /// their independent FTS cache. Mounted Store readers resolve current sources.
    fn owns_state_directory_archive_sources(&self) -> bool {
        false
    }
    /// 删除指定 chat_id 的会话文件。默认调用 clear。
    fn delete(&self, chat_id: &str) -> Result<()> {
        self.clear(chat_id)
    }
}

/// 系统提示聚合：MEMORY + 近期每日笔记，总长度不超过 max_len。
/// 截断策略：按字符边界逐段追加；预算不足时在当前段截断并停止后续拼装。
/// 纯函数，供 agent::context 使用；可 host 单测。
fn push_bounded_char_boundary(out: &mut String, input: &str, max_len: usize) -> bool {
    let remaining = max_len.saturating_sub(out.len());
    if remaining == 0 {
        return false;
    }
    if input.len() <= remaining {
        out.push_str(input);
        return true;
    }
    let mut end = remaining;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    if end > 0 {
        out.push_str(&input[..end]);
    }
    false
}

pub(crate) fn append_system_prompt_base(out: &mut String, memory: &str, max_len: usize) {
    out.clear();
    let base_hint = memory.len();
    let reserve_hint = base_hint.min(max_len);
    if out.capacity() < reserve_hint {
        out.reserve(reserve_hint - out.capacity());
    }
    let _ = push_bounded_char_boundary(out, memory.trim(), max_len);
}

pub(crate) fn append_system_prompt_daily_note(
    out: &mut String,
    note: &str,
    max_len: usize,
) -> bool {
    const SEP: &str = "\n\n";
    if out.len() >= max_len {
        return false;
    }
    if !push_bounded_char_boundary(out, SEP, max_len) {
        return false;
    }
    push_bounded_char_boundary(out, note.trim(), max_len)
}

pub fn build_system_prompt(memory: &str, daily_notes: &[String], max_len: usize) -> String {
    let mut out = String::with_capacity(max_len.min(memory.len() + 512));
    append_system_prompt_base(&mut out, memory, max_len);
    for note in daily_notes {
        if !append_system_prompt_daily_note(&mut out, note, max_len) {
            break;
        }
    }
    out
}

/// 单次 remind tick：检查到点提醒并注入 inbound。
/// 由 bg_timer 每 60s 调用一次。
pub(crate) fn remind_tick(
    remind_store: &dyn RemindAtStore,
    mut cleanup: impl FnMut(&crate::reminder::ReminderItem) -> Result<()>,
    inbound_tx: &crate::bus::SystemInboundTx,
    resolve_locale: &std::sync::Arc<dyn Fn() -> crate::i18n::Locale + Send + Sync>,
) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let limit = crate::constants::DUE_REMINDER_SWEEP_BATCH_MAX.min(inbound_tx.remaining_capacity());
    if limit == 0 {
        return;
    }
    let due = match remind_store.list_due(now, limit) {
        Ok(due) => due,
        Err(error) => {
            log::warn!("[memory::remind_tick] failed to list due reminders: {error}");
            return;
        }
    };
    for reminder in due {
        let loc = resolve_locale();
        let prefix = crate::i18n::tr(crate::i18n::Message::RemindPrefix, loc);
        let content = format!("{}{}", prefix, reminder.context);
        let Ok(msg) = PcMsg::new_inbound_with_ingress(
            reminder.channel.as_str(),
            reminder.chat_id.as_str(),
            content,
            false,
            crate::bus::IngressKind::System,
        ) else {
            log::warn!(
                "[memory::remind_tick] failed to build system inbound for reminder {}",
                reminder.id
            );
            continue;
        };
        match inbound_tx.try_send(msg) {
            Ok(()) => match remind_store.delete_due(&reminder) {
                Ok(true) => {
                    if let Err(error) = cleanup(&reminder) {
                        log::warn!(
                                "[memory::remind_tick] linked calendar cleanup failed for reminder {}: {}",
                                reminder.id,
                                error
                            );
                    }
                }
                Ok(false) => {}
                Err(error) => {
                    log::warn!(
                        "[memory::remind_tick] failed to delete delivered reminder {}: {}",
                        reminder.id,
                        error
                    );
                }
            },
            Err(crate::bus::SystemInboundTrySendError::Full)
            | Err(crate::bus::SystemInboundTrySendError::Disconnected) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::build_system_prompt;
    use crate::bus::new_system_inbound_channel;
    use crate::compact_runtime::CompactSortExt;
    use crate::error::Result;
    use crate::memory::RemindAtStore;
    use crate::reminder::ReminderItem;
    use std::sync::Mutex;

    #[test]
    fn build_system_prompt_respects_max_len() {
        let memory = "Memory";
        let notes = vec!["Note1".to_string(), "Note2".to_string()];
        let out = build_system_prompt(memory, &notes, 20);
        assert!(out.len() <= 20);
    }

    #[test]
    fn build_system_prompt_order() {
        let out = build_system_prompt("Memory", &["Note".to_string()], 100);
        assert!(out.starts_with("Memory"));
        assert!(out.contains("Note"));
    }

    #[derive(Default)]
    struct StubRemindAtStore {
        items: Mutex<Vec<ReminderItem>>,
    }

    impl RemindAtStore for StubRemindAtStore {
        fn get(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<Option<ReminderItem>> {
            Ok(None)
        }

        fn upsert(&self, reminder: &ReminderItem) -> Result<()> {
            let mut items = self.items.lock().expect("items lock");
            items.push(reminder.clone());
            items.compact_sort_by(|left, right| {
                left.at_unix_secs
                    .cmp(&right.at_unix_secs)
                    .then_with(|| left.id.cmp(&right.id))
            });
            Ok(())
        }

        fn delete(&self, channel: &str, chat_id: &str, id: &str) -> Result<bool> {
            let mut items = self.items.lock().expect("items lock");
            let Some(idx) = items.iter().position(|item| {
                item.channel == channel && item.chat_id == chat_id && item.id == id
            }) else {
                return Ok(false);
            };
            items.remove(idx);
            Ok(true)
        }

        fn list_due(&self, now_unix_secs: u64, limit: usize) -> Result<Vec<ReminderItem>> {
            Ok(self
                .items
                .lock()
                .expect("items lock")
                .iter()
                .filter(|item| item.at_unix_secs <= now_unix_secs)
                .take(limit)
                .cloned()
                .collect())
        }

        fn delete_due(&self, reminder: &ReminderItem) -> Result<bool> {
            let mut items = self.items.lock().expect("items lock");
            let Some(idx) = items.iter().position(|item| item == reminder) else {
                return Ok(false);
            };
            items.remove(idx);
            Ok(true)
        }

        fn list_upcoming(
            &self,
            _channel: &str,
            _chat_id: &str,
            _now_unix_secs: u64,
            _limit: usize,
        ) -> Result<Vec<ReminderItem>> {
            Ok(Vec::new())
        }
    }

    impl StubRemindAtStore {
        fn new(items: Vec<ReminderItem>) -> Self {
            Self {
                items: Mutex::new(items),
            }
        }

        fn ids(&self) -> Vec<String> {
            self.items
                .lock()
                .expect("items lock")
                .iter()
                .map(|item| item.id.clone())
                .collect()
        }
    }

    fn reminder(id: &str) -> ReminderItem {
        ReminderItem {
            id: id.to_string(),
            channel: "chat_channel".to_string(),
            chat_id: "chat-1".to_string(),
            at_unix_secs: 1,
            context: format!("reminder-{id}"),
            ..ReminderItem::default()
        }
    }

    #[test]
    fn remind_tick_runs_cleanup_then_injects_message() {
        let store = StubRemindAtStore::new(vec![ReminderItem {
            id: "rem-1".to_string(),
            channel: "chat_channel".to_string(),
            chat_id: "chat-1".to_string(),
            at_unix_secs: 1,
            context: "喝水".to_string(),
            ..ReminderItem::default()
        }]);
        let cleaned = Mutex::new(Vec::new());
        let (tx, rx, _) = new_system_inbound_channel(4);
        let resolve_locale: std::sync::Arc<dyn Fn() -> crate::i18n::Locale + Send + Sync> =
            std::sync::Arc::new(|| crate::i18n::Locale::Zh);

        super::remind_tick(
            &store,
            |reminder| {
                cleaned
                    .lock()
                    .expect("cleaned lock")
                    .push(reminder.id.clone());
                Ok(())
            },
            &tx,
            &resolve_locale,
        );

        assert_eq!(
            cleaned.lock().expect("cleaned lock").as_slice(),
            &["rem-1".to_string()]
        );
        let msg = rx.recv().expect("message");
        assert!(msg.content.contains("喝水"));
        assert_eq!(msg.ingress, crate::bus::IngressKind::System);
    }

    #[test]
    fn remind_tick_processes_at_most_four_due_items_per_tick() {
        let store =
            StubRemindAtStore::new((0..5).map(|idx| reminder(&format!("rem-{idx}"))).collect());
        let cleaned = Mutex::new(Vec::new());
        let (tx, rx, _) = new_system_inbound_channel(16);
        let resolve_locale: std::sync::Arc<dyn Fn() -> crate::i18n::Locale + Send + Sync> =
            std::sync::Arc::new(|| crate::i18n::Locale::Zh);

        super::remind_tick(
            &store,
            |reminder| {
                cleaned
                    .lock()
                    .expect("cleaned lock")
                    .push(reminder.id.clone());
                Ok(())
            },
            &tx,
            &resolve_locale,
        );

        let delivered = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
        assert_eq!(delivered.len(), 4);
        assert_eq!(
            cleaned.lock().expect("cleaned lock").as_slice(),
            &[
                "rem-0".to_string(),
                "rem-1".to_string(),
                "rem-2".to_string(),
                "rem-3".to_string()
            ]
        );
        assert_eq!(store.ids(), vec!["rem-4".to_string()]);
    }

    #[test]
    fn remind_tick_requeues_when_system_inbound_is_disconnected() {
        let store = StubRemindAtStore::new(vec![reminder("rem-1")]);
        let cleaned = Mutex::new(Vec::new());
        let (tx, rx, _) = new_system_inbound_channel(1);
        drop(rx);
        let resolve_locale: std::sync::Arc<dyn Fn() -> crate::i18n::Locale + Send + Sync> =
            std::sync::Arc::new(|| crate::i18n::Locale::Zh);

        super::remind_tick(
            &store,
            |reminder| {
                cleaned
                    .lock()
                    .expect("cleaned lock")
                    .push(reminder.id.clone());
                Ok(())
            },
            &tx,
            &resolve_locale,
        );

        assert!(cleaned.lock().expect("cleaned lock").is_empty());
        assert_eq!(store.ids(), vec!["rem-1".to_string()]);
    }
}

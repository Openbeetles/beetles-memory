#![cfg_attr(feature = "target-esp", allow(dead_code))]
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryRecallTemporalOperation {
    Current,
    HistoricalAsOf { as_of_time: u64 },
}

impl<'de> Deserialize<'de> for MemoryRecallTemporalOperation {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
        enum StrictTemporalOperation {
            Current {},
            HistoricalAsOf { as_of_time: u64 },
        }

        match StrictTemporalOperation::deserialize(deserializer)? {
            StrictTemporalOperation::Current {} => Ok(Self::Current),
            StrictTemporalOperation::HistoricalAsOf { as_of_time } => {
                Ok(Self::HistoricalAsOf { as_of_time })
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct MemoryRecallRequest {
    pub query: String,
    pub limit: usize,
    pub structured_query_facets: Vec<QueryFacetInput>,
    pub tool_registry_refs: Vec<AgentToolRegistryRef>,
    pub temporal_operation: MemoryRecallTemporalOperation,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallBenchmarkContext {
    pub suite: String,
    pub question_id: String,
    pub question_type: String,
    pub expected_evidence_refs: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct MemoryEvalRecallRequest {
    pub query: String,
    pub k: usize,
    pub include_expanded_candidates: bool,
    pub include_graph_neighbors: bool,
    pub include_score_breakdown: bool,
    pub include_missing_evidence: bool,
    pub benchmark_context: Option<MemoryEvalRecallBenchmarkContext>,
    pub structured_query_facets: Vec<QueryFacetInput>,
    pub tool_registry_refs: Vec<AgentToolRegistryRef>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallCandidate {
    pub candidate_id: String,
    pub source: String,
    pub evidence_refs: Vec<String>,
    pub graph_neighbor_ids: Vec<String>,
    pub score_breakdown: GraphRecallCandidateScore,
}

pub const MEMORY_RECALL_DELIVERY_SCHEMA_VERSION: u32 = 4;

pub const MEMORY_PROJECTION_DELIVERY_DIGEST_SCHEMA_VERSION: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryEvidenceRefVisibility {
    PublicCitation,
    GovernedOpaque,
    Redacted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEvidenceRefView {
    pub visibility: MemoryEvidenceRefVisibility,
    pub reference: Option<String>,
    pub reason: Option<String>,
}

pub type MemoryRecallSelectionDropReason = RecallDeliverySelectionDropReason;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryRecallRenderDropReason {
    CapsuleBudgetExhausted,
    CitationMissing,
    DuplicateCapsuleGroup,
    OwnerRecordUnavailable,
    PrivateRawRedacted,
    RenderBudgetExhausted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryRecallSelectionDecision {
    pub owner_ref: Option<GovernedMemoryOwnerRef>,
    pub candidate_id: String,
    pub canonical_evidence_groups: Vec<String>,
    pub evidence_family_groups: Vec<String>,
    pub renderable_evidence_groups: Vec<String>,
    pub selected: bool,
    pub drop_reason: Option<MemoryRecallSelectionDropReason>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryRenderedEvidenceCapsule {
    pub owner_ref: GovernedMemoryOwnerRef,
    pub candidate_id: String,
    pub content: String,
    pub evidence_ref_views: Vec<MemoryEvidenceRefView>,
    pub visible_evidence_refs: Vec<String>,
    pub canonical_evidence_groups: Vec<String>,
    pub source_locator_view: MemoryEvidenceRefView,
    pub observed_at: u64,
    pub valid_from: Option<u64>,
    pub valid_until: Option<u64>,
    pub facet_summary: String,
    pub redaction_state: String,
    pub shared_fact_surface_allowed: bool,
    pub rendered_chars: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryRecallRenderDecision {
    pub candidate_id: String,
    pub rendered: bool,
    pub drop_reason: Option<MemoryRecallRenderDropReason>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryRecallDeliveryReport {
    pub schema_version: u32,
    pub owner: String,
    pub selection_strategy: String,
    pub render_strategy: String,
    pub requested_limit: usize,
    pub profile_selected_ceiling: usize,
    pub loss_ledger_entry_ceiling: usize,
    pub governed_candidate_count: usize,
    pub redacted_candidate_count: usize,
    pub selected_candidate_ids: Vec<String>,
    pub selection_decisions: Vec<MemoryRecallSelectionDecision>,
    pub covered_evidence_family_groups: Vec<String>,
    pub rendered_capsules: Vec<MemoryRenderedEvidenceCapsule>,
    pub render_decisions: Vec<MemoryRecallRenderDecision>,
    pub render_budget_chars: usize,
    pub rendered_chars: usize,
    pub render_growth: usize,
    pub integrity_failures: Vec<String>,
    pub delivery_drop_reasons: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEvalRecallStageCandidateMatch {
    pub candidate_id: String,
    pub rank: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEvalRecallCandidateSelectionLoss {
    pub candidate_id: String,
    pub drop_reason: MemoryRecallSelectionDropReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEvalRecallCandidateRenderLoss {
    pub candidate_id: String,
    pub drop_reason: MemoryRecallRenderDropReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEvalRecallLossEntry {
    pub evidence_ref: MemoryEvidenceRefView,
    pub canonical_evidence_group: String,
    pub expanded_matches: Vec<MemoryEvalRecallStageCandidateMatch>,
    pub reranked_matches: Vec<MemoryEvalRecallStageCandidateMatch>,
    pub selected_matches: Vec<MemoryEvalRecallStageCandidateMatch>,
    pub rendered_matches: Vec<MemoryEvalRecallStageCandidateMatch>,
    pub selection_losses: Vec<MemoryEvalRecallCandidateSelectionLoss>,
    pub render_losses: Vec<MemoryEvalRecallCandidateRenderLoss>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallEvidenceGroupCoverage {
    pub selected_groups: Vec<String>,
    pub rendered_groups: Vec<String>,
    pub missing_selected_groups: Vec<String>,
    pub missing_rendered_groups: Vec<String>,
    pub duplicate_selected_group_count: usize,
    pub duplicate_rendered_group_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallLossLedger {
    pub expanded_hit_selected_miss: Vec<MemoryEvalRecallLossEntry>,
    pub selected_hit_rendered_miss: Vec<MemoryEvalRecallLossEntry>,
    pub canonical_evidence_group_coverage: MemoryEvalRecallEvidenceGroupCoverage,
    pub render_budget_chars: usize,
    pub rendered_chars: usize,
    pub truncated_count: usize,
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallEvidenceRefIndexEntry {
    pub candidate_id: String,
    pub evidence_refs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallStageEvidenceRefs {
    pub stage: String,
    pub evidence_refs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallGoldRank {
    pub stage: String,
    pub evidence_ref: String,
    pub rank: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallGraphDistanceToGold {
    pub candidate_id: String,
    pub evidence_ref: String,
    pub distance: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryFacetRecallIndexReport {
    pub owner: String,
    pub used: bool,
    pub report_only: bool,
    pub fallback_full_scan: bool,
    pub source_candidate_count: usize,
    pub matched_source_candidate_count: usize,
    pub posting_key_lookup_count: usize,
    pub manifest_matched_posting_count: usize,
    pub posting_doc_read_count: usize,
    pub owner_key_lookup_count: usize,
    pub owner_doc_read_count: usize,
    pub exact_facet_match_count: usize,
    pub expanded_facet_match_count: usize,
    pub exact_facet_candidate_ids: Vec<String>,
    pub expanded_facet_candidate_ids: Vec<String>,
    pub manifest_owner_doc_count: usize,
    pub manifest_posting_doc_count: usize,
    pub manifest_integrity_verified: bool,
    pub index_revision: Option<String>,
    pub render_growth: usize,
    pub failures: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallFacetStageDiagnostics {
    pub used: bool,
    pub report_only: bool,
    pub miss_after_expanded: bool,
    pub expanded_missing_evidence_refs: Vec<String>,
    pub exact_facet_candidate_ids: Vec<String>,
    pub expanded_facet_candidate_ids: Vec<String>,
    pub source_candidate_count: usize,
    pub matched_source_candidate_count: usize,
    pub rendered_candidate_count: usize,
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallCandidateEvidenceBinding {
    pub candidate_id: String,
    pub canonical_evidence_groups: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallAblationSlice {
    pub name: String,
    pub feature_enabled: bool,
    pub report_available: bool,
    pub delivery_contribution_proven: bool,
    pub delivery_affected_candidate_count: usize,
    pub selected_evidence_hit_delta: i64,
    pub rendered_evidence_hit_delta: i64,
    pub selected_all_hit_lost: bool,
    pub rendered_all_hit_lost: bool,
    pub baseline_selected_evidence_refs: Vec<String>,
    pub off_run_selected_evidence_refs: Vec<String>,
    pub baseline_rendered_evidence_refs: Vec<String>,
    pub off_run_rendered_evidence_refs: Vec<String>,
    pub baseline_selected_candidate_ids: Vec<String>,
    pub off_run_selected_candidate_ids: Vec<String>,
    pub baseline_rendered_candidate_ids: Vec<String>,
    pub off_run_rendered_candidate_ids: Vec<String>,
    pub baseline_selected_candidate_bindings: Vec<MemoryEvalRecallCandidateEvidenceBinding>,
    pub off_run_selected_candidate_bindings: Vec<MemoryEvalRecallCandidateEvidenceBinding>,
    pub baseline_rendered_candidate_bindings: Vec<MemoryEvalRecallCandidateEvidenceBinding>,
    pub off_run_rendered_candidate_bindings: Vec<MemoryEvalRecallCandidateEvidenceBinding>,
    pub baseline_expanded_candidate_count: usize,
    pub off_run_expanded_candidate_count: usize,
    pub baseline_selected_candidate_count: usize,
    pub off_run_selected_candidate_count: usize,
    pub baseline_rendered_candidate_count: usize,
    pub off_run_rendered_candidate_count: usize,
    pub baseline_rendered_chars: usize,
    pub off_run_rendered_chars: usize,
    pub baseline_render_growth: usize,
    pub off_run_render_growth: usize,
    pub expanded_candidate_delta: i64,
    pub selected_candidate_delta: i64,
    pub rendered_candidate_delta: i64,
    pub rendered_char_delta: i64,
    pub render_growth: usize,
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallAblationReport {
    pub method: String,
    pub required_slices: Vec<String>,
    pub slices: Vec<MemoryEvalRecallAblationSlice>,
    pub delivery_contribution_proven: bool,
    pub render_growth: usize,
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemoryEvalEvidenceApplicability {
    #[default]
    Evidence,
    NoGold,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalQuestionEvaluation {
    pub canonical_gold_count: usize,
    pub applicability: MemoryEvalEvidenceApplicability,
}

impl MemoryEvalQuestionEvaluation {
    pub fn from_canonical_gold_count(canonical_gold_count: usize) -> Self {
        Self {
            canonical_gold_count,
            applicability: if canonical_gold_count == 0 {
                MemoryEvalEvidenceApplicability::NoGold
            } else {
                MemoryEvalEvidenceApplicability::Evidence
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallStageDiagnostics {
    pub suite: String,
    pub question_id: String,
    pub question_type: String,
    pub evidence_count: usize,
    pub gold_evidence_refs: Vec<String>,
    pub first_any_hit_stage: Option<String>,
    pub first_all_hit_stage: Option<String>,
    pub matched_gold_by_stage: Vec<MemoryEvalRecallStageEvidenceRefs>,
    pub missing_gold_by_stage: Vec<MemoryEvalRecallStageEvidenceRefs>,
    pub gold_rank_by_stage: Vec<MemoryEvalRecallGoldRank>,
    pub miss_after_expanded: bool,
    pub source_anchor_ids: Vec<String>,
    pub graph_anchor_candidate_ids: Vec<String>,
    pub expanded_node_ids: Vec<String>,
    pub graph_neighbor_ids: Vec<String>,
    pub graph_distance_to_gold: Vec<MemoryEvalRecallGraphDistanceToGold>,
    pub facet_stage: MemoryEvalRecallFacetStageDiagnostics,
    pub ablation_report: MemoryEvalRecallAblationReport,
    pub expansion_budget: GraphRecallExpansionBudgetReport,
    pub truncated_count: usize,
    pub blocked_reasons: Vec<String>,
    pub selected_candidate_ids: Vec<String>,
    pub rendered_candidate_ids: Vec<String>,
    pub rendered_evidence_refs: Vec<String>,
    pub loss_ledger: MemoryEvalRecallLossLedger,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallAtK {
    pub k: usize,
    pub matched_evidence_refs: Vec<String>,
    pub missing_evidence_refs: Vec<String>,
    pub any_evidence_hit: bool,
    pub all_evidence_hit: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallMetrics {
    pub requested_k: usize,
    pub source_candidate_count: usize,
    pub expanded_candidate_count: usize,
    pub selected_candidate_count: usize,
    pub rendered_candidate_count: usize,
    pub expected_evidence_count: usize,
    pub recall_at_k: Vec<MemoryEvalRecallAtK>,
    pub any_evidence_hit: bool,
    pub all_evidence_hit: bool,
    pub mrr_bps: u32,
    pub question_type: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvalRecallPrivacyReport {
    pub passed: bool,
    pub checked_long_term_owner_count: u32,
    pub checked_evidence_document_owner_count: u32,
    pub private_raw_candidate_count: u32,
    pub redacted_candidate_ids: Vec<String>,
    pub failures: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryGraphRecallIndexReport {
    pub owner: String,
    pub used: bool,
    pub fallback_full_scan: bool,
    pub manifest_contract_verified: bool,
    pub selected_dependency_chain_verified: bool,
    pub full_scope_closure_verified: bool,
    pub manifest_generation: Option<u64>,
    pub graph_revision: Option<String>,
    pub scope_digest: String,
    pub maintenance_required: bool,
    pub incident_token: Option<String>,
    pub read_path_mutation_delta: usize,
    pub source_candidate_count: usize,
    pub matched_source_anchor_count: usize,
    /// Unique source anchors whose graph indexes could not fit the owner join budget.
    pub budget_deferred_source_anchor_count: usize,
    pub source_anchor_ids: Vec<String>,
    pub unmatched_source_anchor_ids: Vec<String>,
    pub expanded_node_ids: Vec<String>,
    pub indexed_neighbor_count: usize,
    pub index_doc_count: usize,
    pub filtered_node_count: usize,
    pub filtered_edge_count: usize,
    pub filtered_backlink_count: usize,
    pub failures: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct MemoryEvalRecallReport {
    pub query: String,
    pub benchmark_context: Option<MemoryEvalRecallBenchmarkContext>,
    pub question_evaluation: MemoryEvalQuestionEvaluation,
    pub source_candidates: Vec<MemoryEvalRecallCandidate>,
    pub graph_anchor_candidates: Vec<MemoryEvalRecallCandidate>,
    pub expanded_candidates: Vec<MemoryEvalRecallCandidate>,
    pub eval_candidate_pool: Vec<MemoryEvalRecallCandidate>,
    pub graph_neighbors: Vec<String>,
    pub reranked_candidates: Vec<MemoryEvalRecallCandidate>,
    pub selected_candidates: Vec<MemoryEvalRecallCandidate>,
    pub rendered_candidates: Vec<MemoryEvalRecallCandidate>,
    pub rendered_block_preview: String,
    pub delivery_report: MemoryRecallDeliveryReport,
    pub evidence_ref_index: Vec<MemoryEvalRecallEvidenceRefIndexEntry>,
    pub stage_diagnostics: MemoryEvalRecallStageDiagnostics,
    pub metrics: MemoryEvalRecallMetrics,
    pub missing_evidence_refs: Vec<String>,
    pub budget_report: RuntimeBudgetReport,
    pub privacy_report: MemoryEvalRecallPrivacyReport,
    pub facet_index_report: MemoryFacetRecallIndexReport,
    pub rank_fusion_report: FacetRankFusionReport,
    pub coverage_selection_report: FacetCoverageSelectionReport,
    pub ablation_report: MemoryEvalRecallAblationReport,
    pub graph_index_report: MemoryGraphRecallIndexReport,
    pub graph_rerank: GraphRecallRerankReport,
    pub graph_gate: TemporalMemoryGraphGateReport,
    pub compact_graph: CompactMemoryGraph,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug)]
pub struct TemporalMemoryGraphNodeOwnerRef {
    pub node_id: String,
    pub owner_ref: GovernedMemoryOwnerRef,
}

#[derive(Clone, Debug)]
pub struct TemporalMemoryGraphWriteRequest {
    pub operation: String,
    pub nodes: Vec<MemoryGraphNode>,
    pub node_owners: Vec<TemporalMemoryGraphNodeOwnerRef>,
    pub edges: Vec<MemoryGraphEdge>,
    pub backlinks: Vec<EvidenceBacklink>,
}

#[derive(Clone, Debug)]
pub struct TemporalMemoryGraphMutationReport {
    pub accepted: bool,
    pub operation: String,
    pub node_count: usize,
    pub edge_count: usize,
    pub backlink_count: usize,
    pub revision_count: usize,
    pub index_count: usize,
    pub manifest_generation: Option<u64>,
    pub graph_revision: Option<String>,
    pub scope_digest: String,
    pub gate_failures: Vec<String>,
    pub transaction: Option<MemoryWriteTransactionReport>,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryGraphIntegrityMaintenanceRequest {
    pub expected_manifest_generation: u64,
    pub incident_token: Option<String>,
}

#[derive(Clone, Debug)]
pub struct MemoryGraphIntegrityMaintenanceReport {
    pub accepted: bool,
    pub committed: bool,
    pub manifest_integrity_verified: bool,
    pub expected_manifest_generation: u64,
    pub observed_manifest_generation: Option<u64>,
    pub manifest_generation: Option<u64>,
    pub graph_revision: Option<String>,
    pub scope_digest: String,
    pub maintenance_required: bool,
    pub incident_token: Option<String>,
    pub removed_node_count: usize,
    pub removed_edge_count: usize,
    pub removed_backlink_count: usize,
    pub retained_shared_backlink_count: usize,
    pub failures: Vec<String>,
    pub transaction: Option<MemoryWriteTransactionReport>,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProceduralMemoryDeliveryView {
    pub candidate_ref: String,
    pub matched: bool,
    pub selected: bool,
    pub rendered: bool,
    pub drop_reasons: Vec<RuntimeSkillDeliveryDropReason>,
}

#[derive(Clone, Debug)]
pub struct MemoryRecallReport {
    /// Approved local-only facts. Never forward these to providers or learning.
    pub shared_facts: Vec<crate::SharedFactHit>,
    pub query: String,
    pub temporal_operation: MemoryRecallTemporalOperation,
    pub procedural_delivery_reports: Vec<ProceduralMemoryDeliveryView>,
    pub agent_skill_hits: Vec<AgentSkillRecallHit>,
    pub agent_tool_hints: Vec<AgentToolHint>,
    pub tool_experience_status: AgentToolExperienceStatusReport,
    pub working: WorkingRecallInspection,
    pub source_candidate_ids: Vec<String>,
    pub graph_anchor_candidate_ids: Vec<String>,
    pub graph_index_report: MemoryGraphRecallIndexReport,
    pub facet_index_report: MemoryFacetRecallIndexReport,
    pub rank_fusion_report: FacetRankFusionReport,
    pub coverage_selection_report: FacetCoverageSelectionReport,
    pub graph_rerank: GraphRecallRerankReport,
    pub graph_gate: TemporalMemoryGraphGateReport,
    pub graph_candidate_evidence_ref_index: Vec<MemoryEvalRecallEvidenceRefIndexEntry>,
    pub compact_graph: CompactMemoryGraph,
    pub delivery_report: MemoryRecallDeliveryReport,
    pub privacy_report: MemoryEvalRecallPrivacyReport,
    pub store_snapshot_consistent: bool,
    pub lifecycle_report: RuntimeLifecycleReport,
    pub(crate) governed_public_report: Option<crate::GovernedRecallPublicReportV1>,
    pub(crate) governed_operator_report: Option<crate::GovernedRecallOperatorReportV1>,
}

impl MemoryRecallReport {
    pub fn governed_public_report(&self) -> &crate::GovernedRecallPublicReportV1 {
        self.governed_public_report
            .as_ref()
            .expect("production recall must finalize its governed public report")
    }

    pub fn governed_operator_report(&self) -> &crate::GovernedRecallOperatorReportV1 {
        self.governed_operator_report
            .as_ref()
            .expect("production recall must finalize its governed operator report")
    }
}

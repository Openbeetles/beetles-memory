use super::*;

#[derive(Clone, Copy)]
pub(super) struct P7TrustedDataset {
    pub(super) suite: &'static str,
    pub(super) file_name: &'static str,
    pub(super) input_sha256: &'static str,
}

pub(super) const P7_TRUSTED_DATASETS: [P7TrustedDataset; 4] = [
    P7TrustedDataset {
        suite: "locomo",
        file_name: "locomo10.json",
        input_sha256: "79fa87e90f04081343b8c8debecb80a9a6842b76a7aa537dc9fdf651ea698ff4",
    },
    P7TrustedDataset {
        suite: "longmemeval_oracle",
        file_name: "longmemeval_oracle.json",
        input_sha256: "821a2034d219ab45846873dd14c14f12cfe7776e73527a483f9dac095d38620c",
    },
    P7TrustedDataset {
        suite: "longmemeval_s_cleaned",
        file_name: "longmemeval_s_cleaned.json",
        input_sha256: "d6f21ea9d60a0d56f34a05b609c79c88a451d2ae03597821ea3d5a9678c3a442",
    },
    P7TrustedDataset {
        suite: "longmemeval_m_cleaned",
        file_name: "longmemeval_m_cleaned.json",
        input_sha256: "9d79e5524794a2e6900a3aa9cb7d9152c5a3e8319c9a87c25494ba1eacee495f",
    },
];

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct W4ExternalNoisyBenchmarkSummary {
    #[serde(default)]
    pub suite: String,
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub shards: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_source_sha256: Option<String>,
    #[serde(skip)]
    pub(super) operator_content_hash_verified: bool,
    #[serde(skip)]
    pub(super) producer_identity_digest: Option<String>,
    #[serde(default)]
    pub samples: usize,
    #[serde(default)]
    pub questions: usize,
    #[serde(default)]
    pub evidence_questions: usize,
    #[serde(default)]
    pub no_gold_questions: usize,
    #[serde(default)]
    pub any_evidence_hit: usize,
    #[serde(default)]
    pub all_evidence_hit: usize,
    #[serde(default)]
    pub write_errors: usize,
    #[serde(default)]
    pub recall_errors: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_hit_counts: Option<W4ExternalNoisyStageHitCounts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_diagnostics: Option<W4ExternalNoisyIndexDiagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w4_1_diagnostics: Option<W4ExternalNoisyW41Diagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facet_ablation: Option<W4ExternalNoisyFacetAblationDiagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p7_loss_ledger: Option<W4ExternalNoisyP7LossDiagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p7_production_delivery: Option<W4ExternalNoisyP7ProductionDeliveryDiagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p7_provenance: Option<P7MergedProvenance>,
}

impl W4ExternalNoisyBenchmarkSummary {
    pub fn operator_content_hash_verified(&self) -> bool {
        self.operator_content_hash_verified
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct W4ExternalNoisyStageHitCounts {
    #[serde(default)]
    pub source_any_evidence_hit: usize,
    #[serde(default)]
    pub source_all_evidence_hit: usize,
    #[serde(default)]
    pub expanded_any_evidence_hit: usize,
    #[serde(default)]
    pub expanded_all_evidence_hit: usize,
    #[serde(default)]
    pub reranked_any_evidence_hit: usize,
    #[serde(default)]
    pub reranked_all_evidence_hit: usize,
    #[serde(default)]
    pub selected_any_evidence_hit: usize,
    #[serde(default)]
    pub selected_all_evidence_hit: usize,
    #[serde(default)]
    pub projection_selected_any_evidence_hit: usize,
    #[serde(default)]
    pub projection_selected_all_evidence_hit: usize,
    #[serde(default)]
    pub rendered_any_evidence_hit: usize,
    #[serde(default)]
    pub rendered_all_evidence_hit: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct W4ExternalNoisyIndexDiagnostics {
    #[serde(default)]
    pub questions_with_index_report: usize,
    #[serde(default)]
    pub index_used_questions: usize,
    #[serde(default)]
    pub fallback_full_scan_questions: usize,
    #[serde(default)]
    pub source_candidate_count: usize,
    #[serde(default)]
    pub matched_source_anchor_count: usize,
    #[serde(default)]
    pub unmatched_source_anchor_count: usize,
    #[serde(default)]
    pub indexed_neighbor_count: usize,
    #[serde(default)]
    pub filtered_node_count: usize,
    #[serde(default)]
    pub filtered_edge_count: usize,
    #[serde(default)]
    pub filtered_backlink_count: usize,
    #[serde(default)]
    pub failure_count: usize,
    pub graph_manifest_contract_verified_questions: usize,
    pub graph_selected_dependency_chain_verified_questions: usize,
    pub graph_full_scope_closure_verified_questions: usize,
    pub graph_manifest_generation_present_questions: usize,
    pub graph_revision_present_questions: usize,
    pub graph_scope_digest_present_questions: usize,
    pub graph_maintenance_required_questions: usize,
    pub graph_incident_questions: usize,
    pub graph_read_path_mutation_delta: usize,
    #[serde(default)]
    pub facet_questions_with_index_report: usize,
    #[serde(default)]
    pub facet_index_used_questions: usize,
    #[serde(default)]
    pub facet_report_only_questions: usize,
    #[serde(default)]
    pub facet_fallback_full_scan_questions: usize,
    #[serde(default)]
    pub facet_source_candidate_count: usize,
    #[serde(default)]
    pub facet_matched_source_candidate_count: usize,
    #[serde(default)]
    pub facet_posting_key_lookup_count: usize,
    #[serde(default)]
    pub facet_manifest_matched_posting_count: usize,
    #[serde(default)]
    pub facet_posting_doc_read_count: usize,
    #[serde(default)]
    pub facet_owner_key_lookup_count: usize,
    #[serde(default)]
    pub facet_owner_doc_read_count: usize,
    #[serde(default)]
    pub facet_zero_posting_key_lookup_questions: usize,
    #[serde(default)]
    pub facet_clean_zero_hit_questions: usize,
    #[serde(default)]
    pub facet_manifest_integrity_verified_questions: usize,
    #[serde(default)]
    pub facet_manifest_integrity_failure_count: usize,
    #[serde(default)]
    pub facet_exact_match_count: usize,
    #[serde(default)]
    pub facet_expanded_match_count: usize,
    #[serde(default)]
    pub facet_failure_count: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct W4ExternalNoisyW41Diagnostics {
    #[serde(default)]
    pub questions_with_w4_1_diagnostics: usize,
    #[serde(default)]
    pub first_any_hit_stage_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub first_all_hit_stage_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub missing_gold_by_stage_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub miss_after_expanded_count: usize,
    #[serde(default)]
    pub gold_rank_found_count: usize,
    #[serde(default)]
    pub gold_rank_missing_count: usize,
    #[serde(default)]
    pub gold_rank_sum: usize,
    #[serde(default)]
    pub truncated_count: usize,
    #[serde(default)]
    pub blocked_reason_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub question_type_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub evidence_count_buckets: BTreeMap<String, usize>,
    #[serde(default)]
    pub source_signature_count: usize,
    #[serde(default)]
    pub repeated_source_signature_questions: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct W4ExternalNoisyFacetAblationDiagnostics {
    #[serde(default)]
    pub questions_with_ablation_report: usize,
    #[serde(default)]
    pub method_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub delivery_contribution_proven_questions: usize,
    #[serde(default)]
    pub render_growth: usize,
    #[serde(default)]
    pub required_slice_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub report_available_slice_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub delivery_contribution_proven_slice_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub delivery_affected_candidate_occurrences: usize,
    #[serde(default)]
    pub selected_evidence_hit_delta: BTreeMap<String, i64>,
    #[serde(default)]
    pub rendered_evidence_hit_delta: BTreeMap<String, i64>,
    #[serde(default)]
    pub selected_all_hit_loss_count: BTreeMap<String, usize>,
    #[serde(default)]
    pub evidence_family_rotation_selected_all_hit_loss_count: BTreeMap<String, usize>,
    #[serde(default)]
    pub rendered_all_hit_loss_count: BTreeMap<String, usize>,
    #[serde(default)]
    pub expanded_candidate_delta: BTreeMap<String, i64>,
    #[serde(default)]
    pub selected_candidate_delta: BTreeMap<String, i64>,
    #[serde(default)]
    pub rendered_candidate_delta: BTreeMap<String, i64>,
    #[serde(default)]
    pub rendered_char_delta: BTreeMap<String, i64>,
    #[serde(default)]
    pub blocked_reason_counts: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct W4ExternalNoisyP7LossDiagnostics {
    #[serde(default)]
    pub questions_with_loss_ledger: usize,
    #[serde(default)]
    pub expanded_hit_selected_miss_questions: usize,
    #[serde(default)]
    pub eval_selected_hit_rendered_miss_questions: usize,
    #[serde(default)]
    pub expanded_hit_selected_miss_evidence: usize,
    #[serde(default)]
    pub eval_selected_hit_rendered_miss_evidence: usize,
    #[serde(default)]
    pub eval_selected_hit_projection_selected_miss_questions: usize,
    #[serde(default)]
    pub eval_selected_hit_projection_selected_miss_evidence: usize,
    #[serde(default)]
    pub selected_hit_final_rendered_miss_questions: usize,
    #[serde(default)]
    pub selected_hit_final_rendered_miss_evidence: usize,
    #[serde(default)]
    pub eval_truncated_count: usize,
    #[serde(default)]
    pub eval_blocked_reason_counts: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct W4ExternalNoisyP7ProductionDeliveryDiagnostics {
    #[serde(default)]
    pub questions_with_delivery_report: usize,
    #[serde(default)]
    pub eval_selected_matches_delivery_questions: usize,
    #[serde(default)]
    pub eval_rendered_matches_delivery_questions: usize,
    #[serde(default)]
    pub projection_selected_sources_proven_questions: usize,
    #[serde(default)]
    pub projection_delivery_proof_questions: usize,
    #[serde(default)]
    pub final_projection_integrity_questions: usize,
    #[serde(default)]
    pub final_projection_integrity_passed_questions: usize,
    #[serde(default)]
    pub final_projection_raw_private_violation_count: usize,
    #[serde(default)]
    pub final_projection_blocked_source_count: usize,
    #[serde(default)]
    pub final_projection_redacted_source_count: usize,
    #[serde(default)]
    pub schema_version_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub render_growth: usize,
    #[serde(default)]
    pub privacy_leak_count: usize,
    #[serde(default)]
    pub cross_subject_leak_count: usize,
    #[serde(default)]
    pub raw_soul_private_material_count: usize,
    #[serde(default)]
    pub blocked_reason_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub delivery_drop_reason_counts: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct W4ExternalNoisyP7ShardDigest {
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub shard: String,
    #[serde(default)]
    pub summary_sha256: String,
    #[serde(default)]
    pub detail_sha256: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7MergedProvenance {
    pub schema_version: String,
    pub run_id: String,
    pub contract_version: String,
    pub sdk_report_schema_version: u32,
    pub sdk_build_fingerprint: String,
    pub runner_build_fingerprint: String,
    pub runner_lock_fingerprint: String,
    pub executable_sha256: String,
    pub build_profile: String,
    pub gate_attestation_sha256: String,
    pub release_metadata_sha256: String,
    pub gate_source_fingerprint: String,
    pub gate_source_manifest_sha256: String,
    pub gate_ids: Vec<String>,
    pub cohort_admission_sha256: String,
    pub input_sha256: String,
    pub detail_schema_version: String,
    pub producer_identity: P7RecordedProducerIdentity,
    pub merged_detail_sha256: String,
    pub ordered_shard_digest_manifest: Vec<W4ExternalNoisyP7ShardDigest>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct W4ExternalNoisySuiteReport {
    pub suite: String,
    pub run_id: String,
    pub completed: bool,
    pub samples: usize,
    pub questions: usize,
    pub evidence_questions: usize,
    pub no_gold_questions: usize,
    pub any_evidence_hit: usize,
    pub all_evidence_hit: usize,
    pub write_errors: usize,
    pub recall_errors: usize,
    pub shard_count: usize,
    pub expected_shard_count: Option<usize>,
    pub shards_valid: bool,
    pub expected_samples: Option<usize>,
    pub expected_questions: Option<usize>,
    pub expected_evidence_questions: Option<usize>,
    pub row_counts_valid: bool,
    pub summary_sha256: Option<String>,
    pub runner_source_sha256: Option<String>,
    pub any_evidence_hit_bps: u32,
    pub all_evidence_hit_bps: u32,
    pub noisy_split: bool,
    pub oracle_sanity_only: bool,
    pub baseline_any_evidence_hit: Option<usize>,
    pub baseline_all_evidence_hit: Option<usize>,
    pub regressed_against_baseline: bool,
    pub improved_against_baseline: bool,
    pub stage_hit_counts: Option<W4ExternalNoisyStageHitCounts>,
    pub index_diagnostics: Option<W4ExternalNoisyIndexDiagnostics>,
    pub w4_1_diagnostics: Option<W4ExternalNoisyW41Diagnostics>,
    pub facet_ablation: Option<W4ExternalNoisyFacetAblationDiagnostics>,
    pub p7_loss_ledger: Option<W4ExternalNoisyP7LossDiagnostics>,
    pub p7_production_delivery: Option<W4ExternalNoisyP7ProductionDeliveryDiagnostics>,
    pub p7_provenance: Option<P7MergedProvenance>,
    pub stage_attributed_improvement: bool,
    pub index_effect_proven: bool,
    pub facet_ablation_effect_proven: bool,
    pub facet_ablation_no_render_growth: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct W4ExternalNoisyWallReport {
    pub release_gate_passed: bool,
    pub benchmark_gate_passed: bool,
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p7_preflight: Option<P7RunnerPreflightReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p7_maximum_rss: Option<P7MaximumRssEvidence>,
    pub p7_maximum_rss_attached: bool,
    pub p7_maximum_rss_within_limit: bool,
    pub cohort_valid: bool,
    pub summary_attached: bool,
    pub required_suites_covered: bool,
    pub noisy_splits_covered: bool,
    pub completed: bool,
    pub no_runner_errors: bool,
    pub row_counts_covered: bool,
    pub shards_valid: bool,
    pub provenance_attached: bool,
    pub stage_diagnostics_attached: bool,
    pub index_diagnostics_attached: bool,
    pub index_no_full_scan: bool,
    pub w4_1_diagnostics_attached: bool,
    pub facet_ablation_attached: bool,
    pub oracle_sanity_only: bool,
    pub noisy_improvement_proven: bool,
    pub stage_attributed_improvement_proven: bool,
    pub index_effect_proven: bool,
    pub facet_ablation_effect_proven: bool,
    pub facet_ablation_no_render_growth: bool,
    pub p7_loss_ledger_attached: bool,
    pub p7_selection_loss_reduced: bool,
    pub p7_render_loss_reduced: bool,
    pub p7_ablation_effect_proven: bool,
    pub p7_no_render_growth: bool,
    pub p7_index_no_full_scan: bool,
    pub p7_no_privacy_regression: bool,
    pub p7_soul_regression_gate: P7SoulRegressionGateReport,
    pub p7_no_p6_regression: bool,
    pub p7_production_delivery_proven: bool,
    pub p7_provenance_valid: bool,
    pub producer_identities: Vec<P7ProducerIdentity>,
    pub verifier_identity: P7VerifierIdentity,
    pub verification_receipt: Option<P7VerificationReceipt>,
    pub verifier_performance: P7VerifierPerformanceReport,
    pub suite_reports: Vec<W4ExternalNoisySuiteReport>,
    pub blocked_reasons: Vec<String>,
}

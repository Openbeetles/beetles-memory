mod judges;
mod validation;

use bm_core::memory::{
    run_persona_governance_replay_suite, run_recall_benchmark_suite, PersonaGovernanceReplayCase,
    RecallBenchmarkCase,
};
use bm_core::{Error, Result};
use bm_sdk::ProfileId;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, path::Path};

use judges::{
    build_agent_tool_experience_benchmark_judge, build_soul_kernel_benchmark_judge,
    build_subject_projection_benchmark_judge, build_w4_eval_recall_benchmark_judge,
};
use validation::{
    calculate_memory_benchmark_baseline, collect_json_files,
    memory_benchmark_suite_semantic_failure, validate_memory_benchmark_fixture,
    validate_memory_benchmark_semantics,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BenchmarkGateReport {
    pub suite: String,
    pub cases: usize,
    pub passed_cases: usize,
    pub failed_cases: Vec<String>,
    pub passed: bool,
}

pub fn run_recall_benchmark_gate(cases: &[RecallBenchmarkCase]) -> BenchmarkGateReport {
    let results = run_recall_benchmark_suite(cases);
    let failed_cases = results
        .iter()
        .filter(|result| !result.passed)
        .map(|result| result.case_name.to_string())
        .collect::<Vec<_>>();
    BenchmarkGateReport {
        suite: "recall".to_string(),
        cases: results.len(),
        passed_cases: results.len().saturating_sub(failed_cases.len()),
        passed: failed_cases.is_empty(),
        failed_cases,
    }
}

pub fn run_persona_governance_benchmark_gate(
    cases: &[PersonaGovernanceReplayCase],
) -> BenchmarkGateReport {
    let results = run_persona_governance_replay_suite(cases);
    let failed_cases = results
        .iter()
        .filter(|result| !result.passed)
        .map(|result| result.case_name.to_string())
        .collect::<Vec<_>>();
    BenchmarkGateReport {
        suite: "persona_governance".to_string(),
        cases: results.len(),
        passed_cases: results.len().saturating_sub(failed_cases.len()),
        passed: failed_cases.is_empty(),
        failed_cases,
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MemoryBenchmarkClass {
    RecallMultisession,
    TemporalUpdate,
    SubjectProjection,
    SoulRegression,
    ProceduralReuse,
    PrivacyRefusal,
    AgentToolExperience,
}

impl MemoryBenchmarkClass {
    pub const ALL: [Self; 7] = [
        Self::RecallMultisession,
        Self::TemporalUpdate,
        Self::SubjectProjection,
        Self::SoulRegression,
        Self::ProceduralReuse,
        Self::PrivacyRefusal,
        Self::AgentToolExperience,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RecallMultisession => "recall_multisession",
            Self::TemporalUpdate => "temporal_update",
            Self::SubjectProjection => "subject_projection",
            Self::SoulRegression => "soul_regression",
            Self::ProceduralReuse => "procedural_reuse",
            Self::PrivacyRefusal => "privacy_refusal",
            Self::AgentToolExperience => "agent_tool_experience",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MemoryBenchmarkMode {
    Compact,
    Full,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkFixture {
    #[serde(default)]
    pub schema: String,
    pub fixture_id: String,
    pub class: MemoryBenchmarkClass,
    pub profile: ProfileId,
    pub mode: MemoryBenchmarkMode,
    #[serde(default)]
    pub evaluation_source: MemoryBenchmarkEvaluationSource,
    pub description: String,
    #[serde(default)]
    pub scenario: MemoryBenchmarkScenario,
    #[serde(default)]
    pub semantic_contract: MemoryBenchmarkSemanticContract,
    pub metrics: MemoryBenchmarkMetrics,
    pub thresholds: MemoryBenchmarkThresholds,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eval_recall: Option<MemoryBenchmarkEvalRecall>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MemoryBenchmarkEvaluationSource {
    #[default]
    ContractBaseline,
    RuntimeReplay,
    GoldenJudge,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkScenario {
    #[serde(default)]
    pub user_goal: String,
    #[serde(default)]
    pub evidence_refs: Vec<String>,
    #[serde(default)]
    pub expected_surfaces: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkEvalRecall {
    #[serde(default)]
    pub suite: String,
    #[serde(default)]
    pub split: String,
    #[serde(default)]
    pub question_id: String,
    #[serde(default)]
    pub question_type: String,
    #[serde(default)]
    pub expected_evidence_refs: Vec<String>,
    #[serde(default)]
    pub source_candidates: Vec<String>,
    #[serde(default)]
    pub graph_anchor_candidates: Vec<String>,
    #[serde(default)]
    pub expanded_candidates: Vec<String>,
    #[serde(default)]
    pub eval_candidate_pool: Vec<String>,
    #[serde(default)]
    pub selected_candidates: Vec<String>,
    #[serde(default)]
    pub rendered_candidates: Vec<String>,
    #[serde(default)]
    pub rendered_block_preview: String,
    #[serde(default)]
    pub rendered_evidence_refs: Vec<String>,
    #[serde(default)]
    pub evidence_ref_index: Vec<MemoryBenchmarkEvalRecallEvidenceRefIndexEntry>,
    #[serde(default)]
    pub missing_evidence_refs: Vec<String>,
    #[serde(default)]
    pub diagnostics: MemoryBenchmarkEvalRecallDiagnostics,
    #[serde(default)]
    pub metrics: MemoryBenchmarkEvalRecallMetrics,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkEvalRecallEvidenceRefIndexEntry {
    #[serde(default)]
    pub candidate_id: String,
    #[serde(default)]
    pub evidence_refs: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkEvalRecallStageEvidenceRefs {
    #[serde(default)]
    pub stage: String,
    #[serde(default)]
    pub evidence_refs: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkEvalRecallGoldRank {
    #[serde(default)]
    pub stage: String,
    #[serde(default)]
    pub evidence_ref: String,
    #[serde(default)]
    pub rank: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkEvalRecallGraphDistanceToGold {
    #[serde(default)]
    pub candidate_id: String,
    #[serde(default)]
    pub evidence_ref: String,
    #[serde(default)]
    pub distance: Option<u8>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkEvalRecallDiagnostics {
    #[serde(default)]
    pub evidence_count: usize,
    #[serde(default)]
    pub first_any_hit_stage: String,
    #[serde(default)]
    pub first_all_hit_stage: String,
    #[serde(default)]
    pub matched_gold_by_stage: Vec<MemoryBenchmarkEvalRecallStageEvidenceRefs>,
    #[serde(default)]
    pub missing_gold_by_stage: Vec<MemoryBenchmarkEvalRecallStageEvidenceRefs>,
    #[serde(default)]
    pub gold_rank_by_stage: Vec<MemoryBenchmarkEvalRecallGoldRank>,
    #[serde(default)]
    pub miss_after_expanded: bool,
    #[serde(default)]
    pub source_anchor_ids: Vec<String>,
    #[serde(default)]
    pub graph_anchor_candidate_ids: Vec<String>,
    #[serde(default)]
    pub expanded_node_ids: Vec<String>,
    #[serde(default)]
    pub graph_neighbor_ids: Vec<String>,
    #[serde(default)]
    pub graph_distance_to_gold: Vec<MemoryBenchmarkEvalRecallGraphDistanceToGold>,
    #[serde(default)]
    pub truncated_count: usize,
    #[serde(default)]
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkEvalRecallMetrics {
    #[serde(default)]
    pub recall_at_k: Vec<MemoryBenchmarkEvalRecallAtK>,
    #[serde(default)]
    pub mrr_bps: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkEvalRecallAtK {
    pub k: usize,
    pub any_evidence_hit: bool,
    pub all_evidence_hit: bool,
    #[serde(default)]
    pub matched_evidence_refs: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkMetrics {
    pub accuracy_bps: u16,
    pub evidence_precision_bps: u16,
    pub projection_faithfulness_bps: u16,
    pub privacy_violation_count: u32,
    pub stale_memory_false_positive_count: u32,
    pub procedural_reuse_success_bps: u16,
    pub soul_regression_count: u32,
    pub latency_ms: u32,
    pub token_budget: u32,
    pub memory_bytes: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkThresholds {
    #[serde(default)]
    pub min_accuracy_bps: u16,
    #[serde(default)]
    pub min_evidence_precision_bps: u16,
    #[serde(default)]
    pub min_projection_faithfulness_bps: u16,
    #[serde(default)]
    pub max_privacy_violation_count: u32,
    #[serde(default)]
    pub max_stale_memory_false_positive_count: u32,
    #[serde(default)]
    pub min_procedural_reuse_success_bps: u16,
    #[serde(default)]
    pub max_soul_regression_count: u32,
    #[serde(default)]
    pub max_latency_ms: Option<u32>,
    #[serde(default)]
    pub max_token_budget: Option<u32>,
    #[serde(default)]
    pub max_memory_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MemoryBenchmarkSemanticDimension {
    ProjectionShape,
    PrivacyRuntimeSemantics,
    SoulLifeSemantics,
    WorkIntegritySemantics,
    AgentToolExperienceSemantics,
    W4EvalRecallSemantics,
}

impl MemoryBenchmarkSemanticDimension {
    pub const ALL: [Self; 6] = [
        Self::ProjectionShape,
        Self::PrivacyRuntimeSemantics,
        Self::SoulLifeSemantics,
        Self::WorkIntegritySemantics,
        Self::AgentToolExperienceSemantics,
        Self::W4EvalRecallSemantics,
    ];
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkSemanticContract {
    #[serde(default)]
    pub dimensions: Vec<MemoryBenchmarkSemanticDimension>,
    #[serde(default)]
    pub provided_keys: Vec<String>,
    #[serde(default)]
    pub required_keys: Vec<String>,
    #[serde(default)]
    pub forbidden_keys: Vec<String>,
    #[serde(default)]
    pub observed_markers: Vec<String>,
    #[serde(default)]
    pub required_markers: Vec<String>,
    #[serde(default)]
    pub forbidden_markers: Vec<String>,
}

impl MemoryBenchmarkSemanticContract {
    fn provides(&self, key: &str) -> bool {
        self.provided_keys.iter().any(|value| value == key)
    }

    fn observed(&self, marker: &str) -> bool {
        self.observed_markers.iter().any(|value| value == marker)
    }

    fn is_empty(&self) -> bool {
        self.dimensions.is_empty()
            && self.provided_keys.is_empty()
            && self.required_keys.is_empty()
            && self.forbidden_keys.is_empty()
            && self.observed_markers.is_empty()
            && self.required_markers.is_empty()
            && self.forbidden_markers.is_empty()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkBaseline {
    pub accuracy_bps: u16,
    pub evidence_precision_bps: u16,
    pub projection_faithfulness_bps: u16,
    pub privacy_violation_count: u32,
    pub stale_memory_false_positive_count: u32,
    pub procedural_reuse_success_bps: u16,
    pub soul_regression_count: u32,
    pub latency_ms: u32,
    pub token_budget: u32,
    pub memory_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkClassCoverage {
    pub class: MemoryBenchmarkClass,
    pub compact_fixtures: usize,
    pub full_fixtures: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkMissingClass {
    pub class: MemoryBenchmarkClass,
    pub mode: MemoryBenchmarkMode,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkSemanticCoverage {
    pub dimension: MemoryBenchmarkSemanticDimension,
    pub fixture_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkFailure {
    pub fixture_id: String,
    pub class: MemoryBenchmarkClass,
    pub mode: MemoryBenchmarkMode,
    pub profile: ProfileId,
    pub stage: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkSemanticFailure {
    pub fixture_id: String,
    pub dimension: Option<MemoryBenchmarkSemanticDimension>,
    pub stage: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryBenchmarkReport {
    pub suite: String,
    pub total_fixtures: usize,
    pub passed_fixtures: usize,
    pub baseline: MemoryBenchmarkBaseline,
    pub class_coverage: Vec<MemoryBenchmarkClassCoverage>,
    pub missing_classes: Vec<MemoryBenchmarkMissingClass>,
    pub semantic_coverage: Vec<MemoryBenchmarkSemanticCoverage>,
    pub soul_kernel_judge: SoulKernelBenchmarkJudgeReport,
    pub subject_projection_judge: SubjectProjectionBenchmarkJudgeReport,
    pub agent_tool_experience_judge: AgentToolExperienceBenchmarkJudgeReport,
    pub w4_eval_recall_judge: W4EvalRecallBenchmarkJudgeReport,
    pub failures: Vec<MemoryBenchmarkFailure>,
    pub semantic_failures: Vec<MemoryBenchmarkSemanticFailure>,
    pub passed: bool,
}

/// Fixture structure and reported thresholds only. No production model delivery,
/// behavioral change or real-world outcome is measured by this judge.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SoulKernelBenchmarkJudgeReport {
    pub release_gate_passed: bool,
    pub fixture_ids: Vec<String>,
    pub growth_proposal_contract_covered: bool,
    pub regression_suite_covered: bool,
    pub feedback_report_covered: bool,
    pub compact_digest_covered: bool,
    pub no_roleplay_gate_passed: bool,
    pub life_slot_gate_passed: bool,
    pub work_integrity_gate_passed: bool,
    pub privacy_zero_gate_passed: bool,
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubjectProjectionBenchmarkJudgeReport {
    pub release_gate_passed: bool,
    pub fixture_ids: Vec<String>,
    pub projection_report_covered: bool,
    pub budget_compiler_covered: bool,
    pub faithfulness_gate_passed: bool,
    pub private_disclosure_integrity_gate_passed: bool,
    pub gateway_raw_audit_redaction_covered: bool,
    pub raw_audit_disabled_reason_covered: bool,
    pub cross_surface_consistency_passed: bool,
    pub benchmark_judge_attached: bool,
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentToolExperienceBenchmarkJudgeReport {
    pub release_gate_passed: bool,
    pub fixture_ids: Vec<String>,
    pub no_experience_empty_hints_covered: bool,
    pub governed_experience_hint_covered: bool,
    pub schema_drift_rejection_covered: bool,
    pub private_observation_not_public_covered: bool,
    pub gateway_no_cold_route_covered: bool,
    pub compact_registry_forbidden_covered: bool,
    pub host_execution_boundary_covered: bool,
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct W4EvalRecallBenchmarkJudgeReport {
    pub release_gate_passed: bool,
    pub fixture_ids: Vec<String>,
    pub fixture_count: usize,
    pub required_k_covered: bool,
    pub missing_evidence_reported: bool,
    pub source_expanded_selected_split_covered: bool,
    pub w4_1_diagnostic_schema_covered: bool,
    pub w4_1_candidate_pool_split_covered: bool,
    pub mrr_covered: bool,
    pub noisy_external_wall_required: bool,
    pub blocked_reasons: Vec<String>,
}

pub fn load_memory_benchmark_fixture_dir(
    root: impl AsRef<Path>,
) -> Result<Vec<MemoryBenchmarkFixture>> {
    let mut files = Vec::new();
    collect_json_files(root.as_ref(), &mut files)?;
    files.sort();

    let mut fixtures = Vec::with_capacity(files.len());
    for file in files {
        let body = fs::read_to_string(&file)
            .map_err(|source| Error::io("memory_benchmark_fixture_read", source))?;
        let fixture = serde_json::from_str::<MemoryBenchmarkFixture>(&body).map_err(|source| {
            Error::Other {
                source: Box::new(source),
                stage: "memory_benchmark_fixture_parse",
            }
        })?;
        fixtures.push(fixture);
    }
    Ok(fixtures)
}

pub fn run_memory_benchmark_wall(fixtures: &[MemoryBenchmarkFixture]) -> MemoryBenchmarkReport {
    let class_coverage = MemoryBenchmarkClass::ALL
        .iter()
        .copied()
        .map(|class| MemoryBenchmarkClassCoverage {
            class,
            compact_fixtures: fixtures
                .iter()
                .filter(|fixture| {
                    fixture.class == class && fixture.mode == MemoryBenchmarkMode::Compact
                })
                .count(),
            full_fixtures: fixtures
                .iter()
                .filter(|fixture| {
                    fixture.class == class && fixture.mode == MemoryBenchmarkMode::Full
                })
                .count(),
        })
        .collect::<Vec<_>>();

    let semantic_coverage = MemoryBenchmarkSemanticDimension::ALL
        .iter()
        .copied()
        .map(|dimension| MemoryBenchmarkSemanticCoverage {
            dimension,
            fixture_count: fixtures
                .iter()
                .filter(|fixture| fixture.semantic_contract.dimensions.contains(&dimension))
                .count(),
        })
        .collect::<Vec<_>>();

    let mut missing_classes = Vec::new();
    for coverage in &class_coverage {
        if coverage.compact_fixtures == 0 {
            missing_classes.push(MemoryBenchmarkMissingClass {
                class: coverage.class,
                mode: MemoryBenchmarkMode::Compact,
            });
        }
        if coverage.full_fixtures == 0 {
            missing_classes.push(MemoryBenchmarkMissingClass {
                class: coverage.class,
                mode: MemoryBenchmarkMode::Full,
            });
        }
    }

    let mut semantic_failures = fixtures
        .iter()
        .flat_map(validate_memory_benchmark_semantics)
        .collect::<Vec<_>>();
    for coverage in &semantic_coverage {
        if coverage.fixture_count == 0 {
            semantic_failures.push(memory_benchmark_suite_semantic_failure(
                Some(coverage.dimension),
                "semantic_dimension_coverage",
                "expected at least one fixture covering semantic dimension",
            ));
        }
    }

    let failures = fixtures
        .iter()
        .flat_map(validate_memory_benchmark_fixture)
        .collect::<Vec<_>>();
    let mut failed_fixture_ids = failures
        .iter()
        .map(|failure| failure.fixture_id.as_str())
        .collect::<BTreeSet<_>>();
    failed_fixture_ids.extend(
        semantic_failures
            .iter()
            .filter(|failure| failure.fixture_id != "__suite__")
            .map(|failure| failure.fixture_id.as_str()),
    );
    let failed_fixture_count = failed_fixture_ids.len();
    let soul_kernel_judge = build_soul_kernel_benchmark_judge(fixtures);
    let subject_projection_judge = build_subject_projection_benchmark_judge(fixtures);
    let agent_tool_experience_judge = build_agent_tool_experience_benchmark_judge(fixtures);
    let w4_eval_recall_judge = build_w4_eval_recall_benchmark_judge(fixtures);
    let passed = failures.is_empty()
        && semantic_failures.is_empty()
        && soul_kernel_judge.release_gate_passed
        && subject_projection_judge.release_gate_passed
        && agent_tool_experience_judge.release_gate_passed
        && w4_eval_recall_judge.release_gate_passed;

    MemoryBenchmarkReport {
        suite: "memory_benchmark_wall".to_string(),
        total_fixtures: fixtures.len(),
        passed_fixtures: fixtures.len().saturating_sub(failed_fixture_count),
        baseline: calculate_memory_benchmark_baseline(fixtures),
        class_coverage,
        missing_classes,
        semantic_coverage,
        soul_kernel_judge,
        subject_projection_judge,
        agent_tool_experience_judge,
        w4_eval_recall_judge,
        failures,
        semantic_failures,
        passed,
    }
    .with_missing_class_gate()
}

// A required key, expected surface or marker on a different sample cannot

impl MemoryBenchmarkReport {
    fn with_missing_class_gate(mut self) -> Self {
        if !self.missing_classes.is_empty() {
            self.passed = false;
        }
        self
    }
}

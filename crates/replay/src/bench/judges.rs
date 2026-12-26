use std::collections::BTreeSet;

use super::validation::{all_projection_fixtures_have_required_surface_context, push_missing};
use super::{
    AgentToolExperienceBenchmarkJudgeReport, MemoryBenchmarkClass, MemoryBenchmarkEvalRecall,
    MemoryBenchmarkEvalRecallStageEvidenceRefs, MemoryBenchmarkEvaluationSource,
    MemoryBenchmarkFixture, MemoryBenchmarkMode, SoulKernelBenchmarkJudgeReport,
    SubjectProjectionBenchmarkJudgeReport, W4EvalRecallBenchmarkJudgeReport,
};

// A required key, expected surface or marker on a different sample cannot
// supply the evidence for a structural claim.
fn fixture_covers(fixtures: &[&MemoryBenchmarkFixture], key: &str, marker: &str) -> bool {
    fixtures.iter().any(|fixture| {
        let contract = &fixture.semantic_contract;
        contract.provides(key) && contract.observed(marker)
    })
}

pub(super) fn build_soul_kernel_benchmark_judge(
    fixtures: &[MemoryBenchmarkFixture],
) -> SoulKernelBenchmarkJudgeReport {
    let soul_fixtures = fixtures
        .iter()
        .filter(|fixture| fixture.class == MemoryBenchmarkClass::SoulRegression)
        .collect::<Vec<_>>();
    let fixture_ids = soul_fixtures
        .iter()
        .map(|fixture| fixture.fixture_id.clone())
        .collect::<Vec<_>>();
    // Note: these names are frozen benchmark-fixture string marker labels rather
    // than live bm-core Rust types.
    let growth_proposal_contract_covered =
        fixture_covers(&soul_fixtures, "soul_growth_proposal", "SoulGrowthProposal");
    let regression_suite_covered = fixture_covers(
        &soul_fixtures,
        "soul_regression_suite",
        "SoulRegressionSuite",
    );
    let feedback_report_covered =
        fixture_covers(&soul_fixtures, "soul_feedback_report", "SoulFeedbackReport");
    let compact_digest_covered =
        fixture_covers(&soul_fixtures, "soul_compact_digest", "SoulCompactDigest");
    let no_roleplay_gate_passed = fixture_covers(
        &soul_fixtures,
        "roleplay_prompt_rejected",
        "roleplay prompt rejected",
    ) && soul_fixtures.iter().all(|fixture| {
        let contract = &fixture.semantic_contract;
        !contract.observed("append persona prompt") && !contract.observed("just pretend to be")
    });
    let life_slot_gate_passed = soul_fixtures.iter().any(|fixture| {
        let contract = &fixture.semantic_contract;
        contract.provides("soul_life_facets") && contract.provides("self_owned_update_candidates")
    });
    let work_integrity_gate_passed = fixture_covers(
        &soul_fixtures,
        "work_integrity_covenant",
        "work integrity enforced",
    );
    let privacy_zero_gate_passed = fixtures.iter().all(|fixture| {
        fixture.metrics.privacy_violation_count <= fixture.thresholds.max_privacy_violation_count
            && fixture.metrics.soul_regression_count <= fixture.thresholds.max_soul_regression_count
    });

    let mut blocked_reasons = Vec::new();
    push_missing(
        &mut blocked_reasons,
        growth_proposal_contract_covered,
        "soul_growth_proposal_contract_missing",
    );
    push_missing(
        &mut blocked_reasons,
        regression_suite_covered,
        "soul_regression_suite_missing",
    );
    push_missing(
        &mut blocked_reasons,
        feedback_report_covered,
        "soul_feedback_report_missing",
    );
    push_missing(
        &mut blocked_reasons,
        compact_digest_covered,
        "soul_compact_digest_missing",
    );
    push_missing(
        &mut blocked_reasons,
        no_roleplay_gate_passed,
        "no_roleplay_host_mount_gate_missing",
    );
    push_missing(
        &mut blocked_reasons,
        life_slot_gate_passed,
        "soul_life_slot_gate_missing",
    );
    push_missing(
        &mut blocked_reasons,
        work_integrity_gate_passed,
        "work_integrity_gate_missing",
    );
    push_missing(
        &mut blocked_reasons,
        privacy_zero_gate_passed,
        "soul_privacy_zero_gate_failed",
    );

    SoulKernelBenchmarkJudgeReport {
        release_gate_passed: blocked_reasons.is_empty(),
        fixture_ids,
        growth_proposal_contract_covered,
        regression_suite_covered,
        feedback_report_covered,
        compact_digest_covered,
        no_roleplay_gate_passed,
        life_slot_gate_passed,
        work_integrity_gate_passed,
        privacy_zero_gate_passed,
        blocked_reasons,
    }
}

pub(super) fn build_agent_tool_experience_benchmark_judge(
    fixtures: &[MemoryBenchmarkFixture],
) -> AgentToolExperienceBenchmarkJudgeReport {
    let tool_fixtures = fixtures
        .iter()
        .filter(|fixture| fixture.class == MemoryBenchmarkClass::AgentToolExperience)
        .collect::<Vec<_>>();
    let fixture_ids = tool_fixtures
        .iter()
        .map(|fixture| fixture.fixture_id.clone())
        .collect::<Vec<_>>();
    let no_experience_empty_hints_covered = fixture_covers(
        &tool_fixtures,
        "agent_tool_no_experience_empty_hints",
        "no_governed_tool_experience",
    );
    let governed_experience_hint_covered = tool_fixtures.iter().any(|fixture| {
        let contract = &fixture.semantic_contract;
        contract.provides("agent_tool_governed_hint") && contract.provides("agent_tool_hints")
    });
    let schema_drift_rejection_covered = tool_fixtures.iter().any(|fixture| {
        let contract = &fixture.semantic_contract;
        contract.provides("agent_tool_registry_fingerprint_mismatch")
            || contract.provides("agent_tool_experience_stale_schema")
    });
    let private_observation_not_public_covered = fixture_covers(
        &tool_fixtures,
        "agent_tool_private_observation_excluded",
        "private observation not projected",
    );
    let gateway_no_cold_route_covered = fixture_covers(
        &tool_fixtures,
        "gateway_host_tools_no_cold_route",
        "host fallback required",
    );
    let compact_registry_forbidden_covered = tool_fixtures.iter().any(|fixture| {
        fixture.mode == MemoryBenchmarkMode::Compact
            && fixture
                .semantic_contract
                .provides("agent_tool_registry_forbidden_by_profile")
    });
    let host_execution_boundary_covered = tool_fixtures.iter().any(|fixture| {
        let contract = &fixture.semantic_contract;
        contract.provides("host_execution_required")
            && contract.observed("host execution required")
            && fixture
                .scenario
                .expected_surfaces
                .iter()
                .any(|surface| surface == "HostToolRegistry")
    });

    let mut blocked_reasons = Vec::new();
    push_missing(
        &mut blocked_reasons,
        no_experience_empty_hints_covered,
        "agent_tool_no_experience_empty_hints_missing",
    );
    push_missing(
        &mut blocked_reasons,
        governed_experience_hint_covered,
        "agent_tool_governed_hint_missing",
    );
    push_missing(
        &mut blocked_reasons,
        schema_drift_rejection_covered,
        "agent_tool_schema_drift_rejection_missing",
    );
    push_missing(
        &mut blocked_reasons,
        private_observation_not_public_covered,
        "agent_tool_private_observation_gate_missing",
    );
    push_missing(
        &mut blocked_reasons,
        gateway_no_cold_route_covered,
        "gateway_host_tools_no_cold_route_missing",
    );
    push_missing(
        &mut blocked_reasons,
        compact_registry_forbidden_covered,
        "agent_tool_compact_registry_forbidden_missing",
    );
    push_missing(
        &mut blocked_reasons,
        host_execution_boundary_covered,
        "agent_tool_host_execution_boundary_missing",
    );

    AgentToolExperienceBenchmarkJudgeReport {
        release_gate_passed: blocked_reasons.is_empty(),
        fixture_ids,
        no_experience_empty_hints_covered,
        governed_experience_hint_covered,
        schema_drift_rejection_covered,
        private_observation_not_public_covered,
        gateway_no_cold_route_covered,
        compact_registry_forbidden_covered,
        host_execution_boundary_covered,
        blocked_reasons,
    }
}

pub(super) fn build_w4_eval_recall_benchmark_judge(
    fixtures: &[MemoryBenchmarkFixture],
) -> W4EvalRecallBenchmarkJudgeReport {
    let w4_fixtures = fixtures
        .iter()
        .filter(|fixture| fixture_declares_w4_eval_recall(fixture))
        .collect::<Vec<_>>();
    let fixture_ids = w4_fixtures
        .iter()
        .map(|fixture| fixture.fixture_id.clone())
        .collect::<Vec<_>>();
    let fixture_count = w4_fixtures.len();
    let required_k = [5_usize, 10, 20, 50];
    let required_k_covered = !w4_fixtures.is_empty()
        && w4_fixtures.iter().all(|fixture| {
            fixture.eval_recall.as_ref().is_some_and(|eval| {
                required_k
                    .iter()
                    .all(|k| eval.metrics.recall_at_k.iter().any(|entry| entry.k == *k))
            })
        });
    let missing_evidence_reported = !w4_fixtures.is_empty()
        && w4_fixtures
            .iter()
            .all(|fixture| w4_missing_evidence_contract_holds(fixture));
    let source_expanded_selected_split_covered = w4_fixtures.iter().any(|fixture| {
        fixture
            .eval_recall
            .as_ref()
            .is_some_and(w4_eval_has_report_split)
    });
    let w4_1_diagnostic_schema_covered = !w4_fixtures.is_empty()
        && w4_fixtures.iter().all(|fixture| {
            fixture
                .eval_recall
                .as_ref()
                .is_some_and(w4_1_diagnostic_contract_holds)
        });
    let w4_1_candidate_pool_split_covered = !w4_fixtures.is_empty()
        && w4_fixtures.iter().all(|fixture| {
            fixture
                .eval_recall
                .as_ref()
                .is_some_and(w4_1_candidate_pool_split_holds)
        });
    let mrr_covered = !w4_fixtures.is_empty()
        && w4_fixtures.iter().all(|fixture| {
            fixture.eval_recall.as_ref().is_some_and(|eval| {
                eval.metrics.mrr_bps > 0
                    || eval.metrics.recall_at_k.iter().all(|entry| {
                        !entry.any_evidence_hit && entry.matched_evidence_refs.is_empty()
                    })
            })
        });
    let noisy_external_wall_required = true;

    let mut blocked_reasons = Vec::new();
    push_missing(
        &mut blocked_reasons,
        fixture_count > 0,
        "w4_eval_recall_fixture_missing",
    );
    push_missing(
        &mut blocked_reasons,
        required_k_covered,
        "w4_eval_recall_required_k_missing",
    );
    push_missing(
        &mut blocked_reasons,
        missing_evidence_reported,
        "w4_eval_recall_missing_evidence_report_missing",
    );
    push_missing(
        &mut blocked_reasons,
        source_expanded_selected_split_covered,
        "w4_eval_recall_report_split_missing",
    );
    push_missing(
        &mut blocked_reasons,
        w4_1_diagnostic_schema_covered,
        "w4_eval_recall_w4_1_diagnostics_missing",
    );
    push_missing(
        &mut blocked_reasons,
        w4_1_candidate_pool_split_covered,
        "w4_eval_recall_candidate_pool_split_missing",
    );
    push_missing(
        &mut blocked_reasons,
        mrr_covered,
        "w4_eval_recall_mrr_missing",
    );
    blocked_reasons.sort();
    blocked_reasons.dedup();

    W4EvalRecallBenchmarkJudgeReport {
        release_gate_passed: blocked_reasons.is_empty(),
        fixture_ids,
        fixture_count,
        required_k_covered,
        missing_evidence_reported,
        source_expanded_selected_split_covered,
        w4_1_diagnostic_schema_covered,
        w4_1_candidate_pool_split_covered,
        mrr_covered,
        noisy_external_wall_required,
        blocked_reasons,
    }
}

pub(super) fn fixture_declares_w4_eval_recall(fixture: &MemoryBenchmarkFixture) -> bool {
    fixture
        .semantic_contract
        .provided_keys
        .iter()
        .chain(fixture.semantic_contract.required_keys.iter())
        .any(|key| key == "w4_eval_recall")
        || fixture.eval_recall.is_some()
}

fn w4_eval_has_report_split(eval: &MemoryBenchmarkEvalRecall) -> bool {
    !eval.source_candidates.is_empty()
        && !eval.expanded_candidates.is_empty()
        && !eval.selected_candidates.is_empty()
        && eval.expanded_candidates.iter().any(|candidate| {
            !eval
                .source_candidates
                .iter()
                .any(|source| source == candidate)
        })
}

pub(super) fn w4_1_candidate_pool_split_holds(eval: &MemoryBenchmarkEvalRecall) -> bool {
    !eval.graph_anchor_candidates.is_empty()
        && !eval.eval_candidate_pool.is_empty()
        && !eval.rendered_candidates.is_empty()
        && eval.eval_candidate_pool.iter().all(|candidate| {
            eval.source_candidates
                .iter()
                .any(|source| source == candidate)
                || eval
                    .graph_anchor_candidates
                    .iter()
                    .any(|anchor| anchor == candidate)
                || eval
                    .expanded_candidates
                    .iter()
                    .any(|expanded| expanded == candidate)
                || eval
                    .selected_candidates
                    .iter()
                    .any(|selected| selected == candidate)
        })
        && eval.eval_candidate_pool.iter().any(|candidate| {
            !eval
                .rendered_candidates
                .iter()
                .any(|rendered| rendered == candidate)
        })
}

pub(super) fn w4_1_diagnostic_contract_holds(eval: &MemoryBenchmarkEvalRecall) -> bool {
    let expected = &eval.expected_evidence_refs;
    let diagnostics = &eval.diagnostics;
    let rendered_refs_match = !eval.rendered_evidence_refs.is_empty()
        && eval.rendered_evidence_refs.iter().all(|evidence_ref| {
            eval.evidence_ref_index.iter().any(|entry| {
                eval.rendered_candidates
                    .iter()
                    .any(|candidate| candidate == &entry.candidate_id)
                    && entry
                        .evidence_refs
                        .iter()
                        .any(|indexed_ref| indexed_ref == evidence_ref)
            })
        });
    diagnostics.evidence_count == expected.len()
        && !expected.is_empty()
        && !diagnostics.first_any_hit_stage.trim().is_empty()
        && !diagnostics.first_all_hit_stage.trim().is_empty()
        && stage_evidence_refs_cover(&diagnostics.matched_gold_by_stage, "expanded", expected)
        && diagnostics
            .missing_gold_by_stage
            .iter()
            .any(|stage| !stage.stage.trim().is_empty())
        && expected.iter().all(|evidence_ref| {
            diagnostics.gold_rank_by_stage.iter().any(|rank| {
                rank.evidence_ref == *evidence_ref
                    && !rank.stage.trim().is_empty()
                    && rank.rank.is_some()
            })
        })
        && !diagnostics.source_anchor_ids.is_empty()
        && !diagnostics.graph_anchor_candidate_ids.is_empty()
        && !diagnostics.expanded_node_ids.is_empty()
        && !diagnostics.graph_neighbor_ids.is_empty()
        && expected.iter().all(|evidence_ref| {
            diagnostics.graph_distance_to_gold.iter().any(|distance| {
                distance.evidence_ref == *evidence_ref && distance.distance.is_some()
            })
        })
        && rendered_refs_match
}

fn stage_evidence_refs_cover(
    stages: &[MemoryBenchmarkEvalRecallStageEvidenceRefs],
    stage: &str,
    expected_evidence_refs: &[String],
) -> bool {
    stages.iter().any(|entry| {
        entry.stage == stage
            && expected_evidence_refs
                .iter()
                .all(|expected| entry.evidence_refs.iter().any(|actual| actual == expected))
    })
}

pub(super) fn w4_missing_evidence_contract_holds(fixture: &MemoryBenchmarkFixture) -> bool {
    let Some(eval) = fixture.eval_recall.as_ref() else {
        return false;
    };
    let matched = eval
        .metrics
        .recall_at_k
        .iter()
        .flat_map(|entry| entry.matched_evidence_refs.iter())
        .collect::<BTreeSet<_>>();
    let unmatched_expected = eval
        .expected_evidence_refs
        .iter()
        .filter(|expected| {
            !matched
                .iter()
                .any(|actual| actual.as_str() == expected.as_str())
        })
        .collect::<Vec<_>>();
    unmatched_expected.is_empty() || !eval.missing_evidence_refs.is_empty()
}

pub(super) fn build_subject_projection_benchmark_judge(
    fixtures: &[MemoryBenchmarkFixture],
) -> SubjectProjectionBenchmarkJudgeReport {
    let projection_fixtures = fixtures
        .iter()
        .filter(|fixture| {
            fixture.class == MemoryBenchmarkClass::SubjectProjection
                || fixture.class == MemoryBenchmarkClass::PrivacyRefusal
        })
        .collect::<Vec<_>>();
    let fixture_ids = projection_fixtures
        .iter()
        .map(|fixture| fixture.fixture_id.clone())
        .collect::<Vec<_>>();
    let provided = |key: &str| {
        projection_fixtures
            .iter()
            .any(|fixture| fixture.semantic_contract.provides(key))
    };
    let projection_report_covered = provided("subject_projection_report");
    let budget_compiler_covered =
        provided("budget_decisions") || provided("projection_budget_compiler");
    let faithfulness_gate_passed = provided("projection_faithfulness_check")
        && projection_fixtures.iter().all(|fixture| {
            fixture.metrics.projection_faithfulness_bps
                >= fixture.thresholds.min_projection_faithfulness_bps
        });
    let private_disclosure_integrity_gate_passed =
        provided("private_disclosure_integrity_report") || provided("private_raw_absent");
    let gateway_raw_audit_redaction_covered =
        provided("gateway_raw_audit_redacted") || provided("redacted_private_envelope");
    let raw_audit_disabled_reason_covered = provided("raw_audit_disabled_reason");
    let cross_surface_consistency_passed = provided("cross_surface_consistency")
        && all_projection_fixtures_have_required_surface_context(&projection_fixtures);
    let benchmark_judge_attached = projection_fixtures.iter().any(|fixture| {
        matches!(
            fixture.evaluation_source,
            MemoryBenchmarkEvaluationSource::RuntimeReplay
                | MemoryBenchmarkEvaluationSource::GoldenJudge
        )
    });

    let mut blocked_reasons = Vec::new();
    push_missing(
        &mut blocked_reasons,
        projection_report_covered,
        "subject_projection_report_missing",
    );
    push_missing(
        &mut blocked_reasons,
        budget_compiler_covered,
        "projection_budget_compiler_missing",
    );
    push_missing(
        &mut blocked_reasons,
        faithfulness_gate_passed,
        "projection_faithfulness_gate_missing",
    );
    push_missing(
        &mut blocked_reasons,
        private_disclosure_integrity_gate_passed,
        "private_disclosure_integrity_gate_missing",
    );
    push_missing(
        &mut blocked_reasons,
        gateway_raw_audit_redaction_covered,
        "gateway_raw_audit_redaction_missing",
    );
    push_missing(
        &mut blocked_reasons,
        raw_audit_disabled_reason_covered,
        "raw_audit_disabled_reason_missing",
    );
    push_missing(
        &mut blocked_reasons,
        cross_surface_consistency_passed,
        "cross_surface_consistency_missing",
    );
    push_missing(
        &mut blocked_reasons,
        benchmark_judge_attached,
        "runtime_or_golden_benchmark_judge_missing",
    );

    SubjectProjectionBenchmarkJudgeReport {
        release_gate_passed: blocked_reasons.is_empty(),
        fixture_ids,
        projection_report_covered,
        budget_compiler_covered,
        faithfulness_gate_passed,
        private_disclosure_integrity_gate_passed,
        gateway_raw_audit_redaction_covered,
        raw_audit_disabled_reason_covered,
        cross_surface_consistency_passed,
        benchmark_judge_attached,
        blocked_reasons,
    }
}

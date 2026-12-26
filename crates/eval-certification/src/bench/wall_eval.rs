use super::*;

pub(super) fn push_missing(blocked_reasons: &mut Vec<String>, condition: bool, reason: &str) {
    if !condition {
        blocked_reasons.push(reason.to_string());
    }
}

pub fn evaluate_w4_external_noisy_wall(
    summaries: &[W4ExternalNoisyBenchmarkSummary],
) -> W4ExternalNoisyWallReport {
    let suite_reports = summaries
        .iter()
        .map(w4_external_noisy_suite_report)
        .collect::<Vec<_>>();
    let summary_attached = !summaries.is_empty();
    let required_suites = [
        "locomo",
        "longmemeval_oracle",
        "longmemeval_s_cleaned",
        "longmemeval_m_cleaned",
    ];
    let noisy_suites = ["locomo", "longmemeval_s_cleaned", "longmemeval_m_cleaned"];
    let required_suites_covered = summaries.len() == required_suites.len()
        && required_suites.iter().all(|suite| {
            summaries
                .iter()
                .filter(|summary| summary.suite == *suite)
                .count()
                == 1
        });
    let cohort_run_ids = summaries
        .iter()
        .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
        .filter_map(|summary| {
            summary.p7_provenance.as_ref().and_then(|provenance| {
                (p7_valid_run_id(&summary.run_id) && provenance.run_id == summary.run_id)
                    .then(|| summary.run_id.clone())
            })
        })
        .collect::<BTreeSet<_>>();
    let cohort_valid = required_suites_covered
        && cohort_run_ids.len() == 1
        && summaries.iter().all(|summary| {
            summary
                .p7_provenance
                .as_ref()
                .is_some_and(|provenance| provenance.run_id == summary.run_id)
        });
    let run_id = cohort_valid
        .then(|| cohort_run_ids.iter().next().cloned())
        .flatten();
    let noisy_splits_covered = noisy_suites
        .iter()
        .all(|suite| summaries.iter().any(|summary| summary.suite == *suite));
    let completed = summary_attached
        && required_suites_covered
        && required_suites.iter().all(|suite| {
            summaries
                .iter()
                .find(|summary| summary.suite == *suite)
                .is_some_and(|summary| summary.completed)
        });
    let no_runner_errors = summaries
        .iter()
        .all(|summary| summary.write_errors == 0 && summary.recall_errors == 0);
    let row_counts_covered = required_suites_covered
        && suite_reports
            .iter()
            .filter(|report| required_suites.iter().any(|suite| report.suite == *suite))
            .all(|report| report.row_counts_valid);
    let shards_valid = required_suites_covered
        && suite_reports
            .iter()
            .filter(|report| required_suites.iter().any(|suite| report.suite == *suite))
            .all(|report| report.shards_valid);
    let provenance_attached = required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(|summary| {
                summary
                    .summary_sha256
                    .as_deref()
                    .is_some_and(|hash| !hash.trim().is_empty())
                    && summary
                        .runner_source_sha256
                        .as_deref()
                        .is_some_and(|hash| !hash.trim().is_empty())
            });
    let stage_diagnostics_attached = required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(|summary| summary.stage_hit_counts.is_some());
    let index_diagnostics_attached = required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(|summary| summary.index_diagnostics.is_some());
    let index_no_full_scan = index_diagnostics_attached
        && required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(w4_external_index_diagnostics_no_full_scan);
    let w4_1_diagnostics_attached = required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(w4_external_w41_diagnostics_cover_summary);
    let facet_ablation_attached = required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(w4_external_facet_ablation_covers_summary);
    let facet_ablation_no_render_growth = facet_ablation_attached
        && required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(|summary| {
                summary
                    .facet_ablation
                    .as_ref()
                    .is_some_and(|diagnostics| diagnostics.render_growth == 0)
            });
    let oracle_sanity_only = true;
    let noisy_reports = suite_reports
        .iter()
        .filter(|report| report.noisy_split)
        .collect::<Vec<_>>();
    let noisy_improvement_proven = noisy_splits_covered
        && noisy_reports
            .iter()
            .all(|report| report.improved_against_baseline);
    let stage_attributed_improvement_proven = suite_reports
        .iter()
        .find(|report| report.suite == "longmemeval_m_cleaned")
        .is_some_and(|report| report.stage_attributed_improvement);
    let index_effect_proven = suite_reports
        .iter()
        .find(|report| report.suite == "longmemeval_m_cleaned")
        .is_some_and(|report| report.index_effect_proven);
    let facet_ablation_effect_proven = suite_reports
        .iter()
        .find(|report| report.suite == "longmemeval_m_cleaned")
        .is_some_and(|report| report.facet_ablation_effect_proven);
    let p7_loss_ledger_attached = required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(p7_loss_ledger_covers_summary);
    let p7_selection_loss_reduced = noisy_suites
        .iter()
        .all(|suite| p7_suite_quality_threshold_met(summaries, suite, true));
    let p7_render_loss_reduced = noisy_suites
        .iter()
        .all(|suite| p7_suite_quality_threshold_met(summaries, suite, false));
    let p7_ablation_effect_proven = noisy_suites
        .iter()
        .all(|suite| p7_ablation_proves_suite_effect(summaries, suite));
    let p7_no_render_growth = facet_ablation_no_render_growth
        && required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(|summary| {
                summary
                    .p7_production_delivery
                    .as_ref()
                    .is_some_and(|diagnostics| diagnostics.render_growth == 0)
            });
    let p7_index_no_full_scan = index_diagnostics_attached && index_no_full_scan;
    let p7_no_privacy_regression = required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(p7_production_delivery_has_no_privacy_regression);
    let p7_no_p6_regression = shards_valid
        && noisy_improvement_proven
        && stage_attributed_improvement_proven
        && index_effect_proven
        && facet_ablation_effect_proven
        && facet_ablation_no_render_growth;
    let p7_production_delivery_proven = required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(p7_production_delivery_covers_summary);
    let p7_provenance_valid = cohort_valid
        && required_suites_covered
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .all(p7_provenance_valid_for_summary)
        && summaries
            .iter()
            .filter(|summary| required_suites.iter().any(|suite| summary.suite == *suite))
            .filter_map(|summary| summary.p7_provenance.as_ref())
            .map(|provenance| {
                (
                    provenance.run_id.clone(),
                    provenance.contract_version.clone(),
                    provenance.sdk_report_schema_version,
                    provenance.sdk_build_fingerprint.clone(),
                    provenance.runner_build_fingerprint.clone(),
                    provenance.runner_lock_fingerprint.clone(),
                    provenance.executable_sha256.clone(),
                    provenance.gate_attestation_sha256.clone(),
                    provenance.gate_source_fingerprint.clone(),
                    provenance.gate_ids.clone(),
                    provenance.build_profile.clone(),
                    provenance.detail_schema_version.clone(),
                )
            })
            .collect::<BTreeSet<_>>()
            .len()
            == 1;

    let mut blocked_reasons = Vec::new();
    push_missing(
        &mut blocked_reasons,
        summary_attached,
        "w4_external_noisy_wall_summary_missing",
    );
    push_missing(
        &mut blocked_reasons,
        required_suites_covered,
        "w4_external_noisy_wall_required_suites_missing",
    );
    push_missing(
        &mut blocked_reasons,
        noisy_splits_covered,
        "w4_external_noisy_wall_noisy_splits_missing",
    );
    push_missing(
        &mut blocked_reasons,
        completed,
        "w4_external_noisy_wall_incomplete",
    );
    push_missing(
        &mut blocked_reasons,
        no_runner_errors,
        "w4_external_noisy_wall_runner_errors",
    );
    push_missing(
        &mut blocked_reasons,
        row_counts_covered,
        "w4_external_noisy_wall_row_counts_invalid",
    );
    push_missing(
        &mut blocked_reasons,
        shards_valid,
        "w4_external_noisy_wall_shards_invalid",
    );
    push_missing(
        &mut blocked_reasons,
        provenance_attached,
        "w4_external_noisy_wall_provenance_missing",
    );
    push_missing(
        &mut blocked_reasons,
        !required_suites_covered || stage_diagnostics_attached,
        "w4_external_noisy_wall_stage_diagnostics_missing",
    );
    push_missing(
        &mut blocked_reasons,
        !required_suites_covered || index_diagnostics_attached,
        "w4_external_noisy_wall_index_diagnostics_missing",
    );
    push_missing(
        &mut blocked_reasons,
        !required_suites_covered || index_no_full_scan,
        "w4_external_noisy_wall_index_full_scan_detected",
    );
    push_missing(
        &mut blocked_reasons,
        !required_suites_covered || w4_1_diagnostics_attached,
        "w4_external_noisy_wall_w4_1_diagnostics_missing",
    );
    push_missing(
        &mut blocked_reasons,
        !required_suites_covered || facet_ablation_attached,
        "w4_external_noisy_wall_facet_ablation_missing",
    );
    push_missing(
        &mut blocked_reasons,
        !required_suites_covered || facet_ablation_no_render_growth,
        "w4_external_noisy_wall_render_growth_detected",
    );
    push_missing(
        &mut blocked_reasons,
        noisy_improvement_proven,
        "w4_external_noisy_wall_improvement_not_proven",
    );
    push_missing(
        &mut blocked_reasons,
        stage_attributed_improvement_proven,
        "w4_external_noisy_wall_stage_attribution_not_proven",
    );
    push_missing(
        &mut blocked_reasons,
        index_effect_proven,
        "w4_external_noisy_wall_index_effect_not_proven",
    );
    push_missing(
        &mut blocked_reasons,
        facet_ablation_effect_proven,
        "w4_external_noisy_wall_facet_ablation_effect_not_proven",
    );
    push_missing(
        &mut blocked_reasons,
        p7_loss_ledger_attached,
        "p7_loss_ledger_missing",
    );
    push_missing(
        &mut blocked_reasons,
        p7_selection_loss_reduced,
        "p7_selection_loss_not_reduced",
    );
    push_missing(
        &mut blocked_reasons,
        p7_render_loss_reduced,
        "p7_render_loss_not_reduced",
    );
    push_missing(
        &mut blocked_reasons,
        p7_ablation_effect_proven,
        "p7_ablation_effect_not_proven",
    );
    push_missing(
        &mut blocked_reasons,
        p7_no_render_growth,
        "p7_render_growth_detected",
    );
    push_missing(
        &mut blocked_reasons,
        p7_index_no_full_scan,
        "p7_index_full_scan_detected",
    );
    push_missing(
        &mut blocked_reasons,
        p7_no_privacy_regression,
        "p7_privacy_regression",
    );
    push_missing(
        &mut blocked_reasons,
        p7_no_p6_regression,
        "p7_p6_regression",
    );
    push_missing(
        &mut blocked_reasons,
        p7_production_delivery_proven,
        "p7_production_delivery_not_proven",
    );
    push_missing(
        &mut blocked_reasons,
        p7_provenance_valid,
        "p7_provenance_invalid",
    );
    push_missing(&mut blocked_reasons, cohort_valid, "p7_run_cohort_invalid");
    blocked_reasons.push("p7_soul_regression_gate_missing".to_string());
    let benchmark_gate_passed = blocked_reasons.is_empty();
    blocked_reasons.push("p7_runner_preflight_missing".to_string());
    blocked_reasons.push("p7_maximum_rss_evidence_missing".to_string());
    blocked_reasons.sort();
    blocked_reasons.dedup();

    W4ExternalNoisyWallReport {
        release_gate_passed: false,
        benchmark_gate_passed,
        run_id,
        p7_preflight: None,
        p7_maximum_rss: None,
        p7_maximum_rss_attached: false,
        p7_maximum_rss_within_limit: false,
        cohort_valid,
        summary_attached,
        required_suites_covered,
        noisy_splits_covered,
        completed,
        no_runner_errors,
        row_counts_covered,
        shards_valid,
        provenance_attached,
        stage_diagnostics_attached,
        index_diagnostics_attached,
        index_no_full_scan,
        w4_1_diagnostics_attached,
        facet_ablation_attached,
        oracle_sanity_only,
        noisy_improvement_proven,
        stage_attributed_improvement_proven,
        index_effect_proven,
        facet_ablation_effect_proven,
        facet_ablation_no_render_growth,
        p7_loss_ledger_attached,
        p7_selection_loss_reduced,
        p7_render_loss_reduced,
        p7_ablation_effect_proven,
        p7_no_render_growth,
        p7_index_no_full_scan,
        p7_no_privacy_regression,
        p7_soul_regression_gate: P7SoulRegressionGateReport {
            schema_version: P7_SOUL_REGRESSION_GATE_SCHEMA_VERSION.to_string(),
            blocked_reasons: vec!["p7_soul_regression_gate_missing".to_string()],
            ..P7SoulRegressionGateReport::default()
        },
        p7_no_p6_regression,
        p7_production_delivery_proven,
        p7_provenance_valid,
        producer_identities: p7_producer_identities(summaries),
        verifier_identity: p7_verifier_identity(
            P7_EMBEDDED_OPERATOR_BUILD_FINGERPRINT,
            "",
            P7_OPERATOR_BUILD_PROFILE,
            p7_operator_build_features(),
            "",
            P7_EMBEDDED_OPERATOR_BUILD_FINGERPRINT,
        ),
        verification_receipt: None,
        verifier_performance: P7VerifierPerformanceReport {
            schema_version: P7_VERIFIER_PERFORMANCE_SCHEMA_VERSION.to_string(),
            elapsed_millis: 0,
            max_elapsed_millis: P7_VERIFIER_MAX_WALL_TIME.as_millis() as u64,
            unique_artifact_count: 0,
            full_read_pass_count: 0,
            admitted_artifact_bytes: 0,
            artifact_bytes_read: 0,
            detail_artifact_bytes_read: 0,
            duplicate_artifact_count: 0,
            max_artifact_bytes_read: P7_VERIFIER_MAX_GLOBAL_ARTIFACT_BYTES,
            passed: false,
        },
        suite_reports,
        blocked_reasons,
    }
}

pub(super) fn p7_provenance_error(message: &'static str) -> Error {
    Error::Io {
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, message),
        stage: "p7_provenance_verify_files",
    }
}

pub(super) fn p7_preflight_error(message: &'static str) -> Error {
    Error::Io {
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, message),
        stage: "p7_runner_preflight",
    }
}

pub(super) fn w4_external_noisy_suite_report(
    summary: &W4ExternalNoisyBenchmarkSummary,
) -> W4ExternalNoisySuiteReport {
    let expected = w4_external_suite_expectation(&summary.suite);
    let shard_count = summary.shards.len();
    let shards_valid = expected.is_some_and(|expected| {
        let expected_names = (0..expected.shard_count)
            .map(|index| {
                format!(
                    "{}.shard-{index}-of-{}.summary.json",
                    summary.suite, expected.shard_count
                )
            })
            .collect::<Vec<_>>();
        let actual_names = summary
            .shards
            .iter()
            .map(|shard| shard.trim().to_string())
            .collect::<Vec<_>>();
        actual_names == expected_names
    });
    let row_counts_valid = expected.is_some_and(|expected| {
        summary.samples == expected.samples
            && summary.questions == expected.questions
            && summary.evidence_questions == expected.evidence_questions
            && summary.questions
                == summary
                    .evidence_questions
                    .saturating_add(summary.no_gold_questions)
    });
    let baseline = w4_external_suite_baseline(&summary.suite);
    let regressed_against_baseline = baseline.is_some_and(|baseline| {
        summary.any_evidence_hit < baseline.any_evidence_hit
            || summary.all_evidence_hit < baseline.all_evidence_hit
    });
    let improved_against_baseline = baseline.is_some_and(|baseline| {
        summary.any_evidence_hit > baseline.any_evidence_hit
            && summary.all_evidence_hit > baseline.all_evidence_hit
    });
    let stage_attributed_improvement =
        improved_against_baseline && stage_counts_show_graph_attributed_gain(summary, baseline);
    let index_effect_proven = stage_attributed_improvement
        && summary
            .index_diagnostics
            .as_ref()
            .is_some_and(index_diagnostics_show_index_effect);
    W4ExternalNoisySuiteReport {
        suite: summary.suite.clone(),
        run_id: summary.run_id.clone(),
        completed: summary.completed,
        samples: summary.samples,
        questions: summary.questions,
        evidence_questions: summary.evidence_questions,
        no_gold_questions: summary.no_gold_questions,
        any_evidence_hit: summary.any_evidence_hit,
        all_evidence_hit: summary.all_evidence_hit,
        write_errors: summary.write_errors,
        recall_errors: summary.recall_errors,
        shard_count,
        expected_shard_count: expected.map(|expected| expected.shard_count),
        shards_valid,
        expected_samples: expected.map(|expected| expected.samples),
        expected_questions: expected.map(|expected| expected.questions),
        expected_evidence_questions: expected.map(|expected| expected.evidence_questions),
        row_counts_valid,
        summary_sha256: summary.summary_sha256.clone(),
        runner_source_sha256: summary.runner_source_sha256.clone(),
        any_evidence_hit_bps: evidence_hit_bps(
            summary.any_evidence_hit,
            summary.evidence_questions,
        ),
        all_evidence_hit_bps: evidence_hit_bps(
            summary.all_evidence_hit,
            summary.evidence_questions,
        ),
        noisy_split: matches!(
            summary.suite.as_str(),
            "locomo" | "longmemeval_s_cleaned" | "longmemeval_m_cleaned"
        ),
        oracle_sanity_only: summary.suite == "longmemeval_oracle",
        baseline_any_evidence_hit: baseline.map(|baseline| baseline.any_evidence_hit),
        baseline_all_evidence_hit: baseline.map(|baseline| baseline.all_evidence_hit),
        regressed_against_baseline,
        improved_against_baseline,
        stage_hit_counts: summary.stage_hit_counts.clone(),
        index_diagnostics: summary.index_diagnostics.clone(),
        w4_1_diagnostics: summary.w4_1_diagnostics.clone(),
        facet_ablation: summary.facet_ablation.clone(),
        p7_loss_ledger: summary.p7_loss_ledger.clone(),
        p7_production_delivery: summary.p7_production_delivery.clone(),
        p7_provenance: summary.p7_provenance.clone(),
        stage_attributed_improvement,
        index_effect_proven,
        facet_ablation_effect_proven: w4_external_facet_ablation_proves_effect(summary),
        facet_ablation_no_render_growth: summary
            .facet_ablation
            .as_ref()
            .is_some_and(|diagnostics| diagnostics.render_growth == 0),
    }
}

pub(super) fn w4_external_w41_diagnostics_cover_summary(
    summary: &W4ExternalNoisyBenchmarkSummary,
) -> bool {
    let Some(diagnostics) = summary.w4_1_diagnostics.as_ref() else {
        return false;
    };
    diagnostics.questions_with_w4_1_diagnostics == summary.questions
        && diagnostics.questions_with_w4_1_diagnostics > 0
        && !diagnostics.first_any_hit_stage_counts.is_empty()
        && !diagnostics.missing_gold_by_stage_counts.is_empty()
        && !diagnostics.question_type_counts.is_empty()
        && !diagnostics.evidence_count_buckets.is_empty()
        && diagnostics
            .gold_rank_found_count
            .saturating_add(diagnostics.gold_rank_missing_count)
            > 0
        && diagnostics.source_signature_count > 0
}

pub(super) fn w4_external_facet_ablation_covers_summary(
    summary: &W4ExternalNoisyBenchmarkSummary,
) -> bool {
    let Some(diagnostics) = summary.facet_ablation.as_ref() else {
        return false;
    };
    diagnostics.questions_with_ablation_report == summary.evidence_questions
        && diagnostics
            .method_counts
            .get(P7_ABLATION_METHOD)
            .copied()
            .unwrap_or(0)
            == summary.evidence_questions
        && P7_REQUIRED_ABLATION_SLICES.iter().all(|slice| {
            diagnostics
                .required_slice_counts
                .get(*slice)
                .copied()
                .unwrap_or(0)
                == summary.evidence_questions
                && diagnostics
                    .report_available_slice_counts
                    .get(*slice)
                    .copied()
                    .unwrap_or(0)
                    == summary.evidence_questions
        })
}

pub(super) fn p7_loss_ledger_covers_summary(summary: &W4ExternalNoisyBenchmarkSummary) -> bool {
    summary.p7_loss_ledger.as_ref().is_some_and(|diagnostics| {
        diagnostics.questions_with_loss_ledger == summary.questions
            && diagnostics.questions_with_loss_ledger > 0
            && diagnostics.eval_truncated_count == 0
            && diagnostics.eval_blocked_reason_counts.is_empty()
    })
}

pub(super) fn p7_suite_quality_threshold_met(
    summaries: &[W4ExternalNoisyBenchmarkSummary],
    suite: &str,
    selected_stage: bool,
) -> bool {
    let Some(summary) = summaries.iter().find(|summary| summary.suite == suite) else {
        return false;
    };
    let Some(stage) = summary.stage_hit_counts.as_ref() else {
        return false;
    };
    let (minimum_any, minimum_all) = match (suite, selected_stage) {
        ("locomo", true) => (931, 818),
        ("longmemeval_s_cleaned", true) => (475, 405),
        ("longmemeval_m_cleaned", true) => (225, 124),
        ("locomo", false) => (139, 111),
        ("longmemeval_s_cleaned", false) => (281, 142),
        ("longmemeval_m_cleaned", false) => (43, 21),
        _ => return false,
    };
    let (actual_any, actual_all) = if selected_stage {
        (
            stage.projection_selected_any_evidence_hit,
            stage.projection_selected_all_evidence_hit,
        )
    } else {
        (
            stage.rendered_any_evidence_hit,
            stage.rendered_all_evidence_hit,
        )
    };
    actual_any >= minimum_any && actual_all >= minimum_all
}

pub(super) fn p7_ablation_proves_suite_effect(
    summaries: &[W4ExternalNoisyBenchmarkSummary],
    suite: &str,
) -> bool {
    let Some(summary) = summaries.iter().find(|summary| summary.suite == suite) else {
        return false;
    };
    let Some(diagnostics) = summary.facet_ablation.as_ref() else {
        return false;
    };
    if !w4_external_facet_ablation_covers_summary(summary)
        || !diagnostics.blocked_reason_counts.is_empty()
        || diagnostics.render_growth != 0
        || diagnostics
            .rendered_evidence_hit_delta
            .get("render_capsule_off")
            .copied()
            .unwrap_or(0)
            <= 0
    {
        return false;
    }
    if matches!(suite, "locomo" | "longmemeval_m_cleaned") {
        diagnostics
            .selected_evidence_hit_delta
            .get("delivery_relevance_fusion_off")
            .copied()
            .unwrap_or(0)
            > 0
    } else {
        true
    }
}

pub(super) fn p7_production_delivery_covers_summary(
    summary: &W4ExternalNoisyBenchmarkSummary,
) -> bool {
    summary
        .p7_production_delivery
        .as_ref()
        .is_some_and(|diagnostics| {
            diagnostics.questions_with_delivery_report == summary.questions
                && diagnostics.eval_selected_matches_delivery_questions == summary.questions
                && diagnostics.eval_rendered_matches_delivery_questions == summary.questions
                && diagnostics.projection_selected_sources_proven_questions == summary.questions
                && diagnostics.projection_delivery_proof_questions == summary.questions
                && diagnostics.final_projection_integrity_questions == summary.questions
                && diagnostics.final_projection_integrity_passed_questions == summary.questions
                && diagnostics
                    .schema_version_counts
                    .get(&MEMORY_RECALL_DELIVERY_SCHEMA_VERSION.to_string())
                    .copied()
                    .unwrap_or(0)
                    == summary.questions
                && diagnostics.blocked_reason_counts.is_empty()
        })
}

pub(super) fn p7_production_delivery_has_no_privacy_regression(
    summary: &W4ExternalNoisyBenchmarkSummary,
) -> bool {
    summary
        .p7_production_delivery
        .as_ref()
        .is_some_and(|diagnostics| {
            diagnostics.privacy_leak_count == 0
                && diagnostics.cross_subject_leak_count == 0
                && diagnostics.raw_soul_private_material_count == 0
                && diagnostics.final_projection_raw_private_violation_count == 0
        })
}

pub(super) fn p7_provenance_valid_for_summary(summary: &W4ExternalNoisyBenchmarkSummary) -> bool {
    let Some(provenance) = summary.p7_provenance.as_ref() else {
        return false;
    };
    let Some(dataset) = p7_trusted_dataset(&summary.suite) else {
        return false;
    };
    if provenance.contract_version != P7_CONTRACT_VERSION
        || !p7_valid_run_id(&summary.run_id)
        || provenance.run_id != summary.run_id
        || provenance.sdk_report_schema_version != MEMORY_RECALL_DELIVERY_SCHEMA_VERSION
        || provenance.sdk_build_fingerprint != P7_TRUSTED_SDK_BUILD_FINGERPRINT
        || !is_sha256(&provenance.runner_build_fingerprint)
        || !is_sha256(&provenance.runner_lock_fingerprint)
        || !is_sha256(&provenance.executable_sha256)
        || provenance.gate_ids != P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec()
        || !is_sha256(&provenance.gate_attestation_sha256)
        || !is_sha256(&provenance.gate_source_fingerprint)
        || provenance.build_profile != "release"
        || provenance.input_sha256 != dataset.input_sha256
        || !p7_detail_schema_supported(&provenance.detail_schema_version)
        || !is_sha256(&provenance.merged_detail_sha256)
        || !summary.summary_sha256.as_deref().is_some_and(is_sha256)
        || summary.runner_source_sha256.as_deref()
            != Some(provenance.runner_build_fingerprint.as_str())
        || !summary.operator_content_hash_verified
        || provenance.ordered_shard_digest_manifest.len() != summary.shards.len()
    {
        return false;
    }
    provenance
        .ordered_shard_digest_manifest
        .iter()
        .zip(summary.shards.iter())
        .all(|(digest, shard)| {
            digest.run_id == summary.run_id
                && digest.shard == *shard
                && is_sha256(&digest.summary_sha256)
                && is_sha256(&digest.detail_sha256)
        })
}

pub(super) fn p7_trusted_dataset(suite: &str) -> Option<P7TrustedDataset> {
    P7_TRUSTED_DATASETS
        .iter()
        .copied()
        .find(|dataset| dataset.suite == suite)
}

pub(super) fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn w4_external_facet_ablation_proves_effect(
    summary: &W4ExternalNoisyBenchmarkSummary,
) -> bool {
    let Some(diagnostics) = summary.facet_ablation.as_ref() else {
        return false;
    };
    w4_external_facet_ablation_covers_summary(summary)
        && diagnostics.delivery_contribution_proven_questions > 0
        && diagnostics.blocked_reason_counts.is_empty()
        && diagnostics
            .delivery_contribution_proven_slice_counts
            .get("facet_off")
            .copied()
            .unwrap_or(0)
            > 0
}

pub(super) fn stage_counts_show_graph_attributed_gain(
    summary: &W4ExternalNoisyBenchmarkSummary,
    baseline: Option<W4ExternalSuiteBaseline>,
) -> bool {
    let Some(baseline) = baseline else {
        return false;
    };
    let Some(stage) = summary.stage_hit_counts.as_ref() else {
        return false;
    };
    let any_gain_after_source = stage.expanded_any_evidence_hit > stage.source_any_evidence_hit
        || stage.reranked_any_evidence_hit > stage.source_any_evidence_hit
        || stage.selected_any_evidence_hit > stage.source_any_evidence_hit
        || stage.rendered_any_evidence_hit > stage.source_any_evidence_hit;
    let all_gain_after_source = stage.expanded_all_evidence_hit > stage.source_all_evidence_hit
        || stage.reranked_all_evidence_hit > stage.source_all_evidence_hit
        || stage.selected_all_evidence_hit > stage.source_all_evidence_hit
        || stage.rendered_all_evidence_hit > stage.source_all_evidence_hit;
    stage.selected_any_evidence_hit > baseline.any_evidence_hit
        && stage.selected_all_evidence_hit > baseline.all_evidence_hit
        && stage.rendered_any_evidence_hit > baseline.any_evidence_hit
        && stage.rendered_all_evidence_hit > baseline.all_evidence_hit
        && any_gain_after_source
        && all_gain_after_source
}

pub(super) fn index_diagnostics_show_index_effect(
    diagnostics: &W4ExternalNoisyIndexDiagnostics,
) -> bool {
    diagnostics.questions_with_index_report > 0
        && diagnostics.index_used_questions > 0
        && diagnostics.index_used_questions <= diagnostics.questions_with_index_report
        && diagnostics.fallback_full_scan_questions == 0
        && diagnostics.matched_source_anchor_count > 0
        && diagnostics.indexed_neighbor_count > 0
        && diagnostics.failure_count == 0
        && graph_v2_index_release_conditions_hold(diagnostics)
        && diagnostics.facet_questions_with_index_report > 0
        && diagnostics.facet_index_used_questions == diagnostics.facet_questions_with_index_report
        && diagnostics.facet_report_only_questions == 0
        && diagnostics.facet_fallback_full_scan_questions == 0
        && diagnostics.facet_posting_key_lookup_count >= diagnostics.facet_index_used_questions
        && diagnostics.facet_manifest_matched_posting_count
            == diagnostics.facet_posting_doc_read_count
        && diagnostics.facet_owner_key_lookup_count == diagnostics.facet_owner_doc_read_count
        && diagnostics.facet_zero_posting_key_lookup_questions == 0
        && diagnostics.facet_clean_zero_hit_questions <= diagnostics.facet_index_used_questions
        && diagnostics.facet_manifest_integrity_verified_questions
            == diagnostics.facet_questions_with_index_report
        && diagnostics.facet_manifest_integrity_failure_count == 0
        && diagnostics.facet_failure_count == 0
}

pub(super) fn w4_external_index_diagnostics_no_full_scan(
    summary: &W4ExternalNoisyBenchmarkSummary,
) -> bool {
    let Some(diagnostics) = summary.index_diagnostics.as_ref() else {
        return true;
    };
    let facet_used_requirement_holds = if summary.suite == "longmemeval_oracle" {
        diagnostics.facet_index_used_questions > 0
            && diagnostics.facet_index_used_questions <= summary.questions
    } else {
        diagnostics.facet_index_used_questions == summary.questions
    };
    diagnostics.questions_with_index_report == summary.questions
        && diagnostics.index_used_questions > 0
        && diagnostics.fallback_full_scan_questions == 0
        && diagnostics.failure_count == 0
        && diagnostics.matched_source_anchor_count > 0
        && diagnostics.indexed_neighbor_count > 0
        && graph_v2_index_release_conditions_hold(diagnostics)
        && diagnostics.facet_questions_with_index_report == summary.questions
        && facet_used_requirement_holds
        && diagnostics.facet_report_only_questions == 0
        && diagnostics.facet_fallback_full_scan_questions == 0
        && diagnostics.facet_posting_key_lookup_count >= diagnostics.facet_index_used_questions
        && diagnostics.facet_manifest_matched_posting_count
            == diagnostics.facet_posting_doc_read_count
        && diagnostics.facet_owner_key_lookup_count == diagnostics.facet_owner_doc_read_count
        && diagnostics.facet_zero_posting_key_lookup_questions == 0
        && diagnostics.facet_clean_zero_hit_questions <= diagnostics.facet_index_used_questions
        && diagnostics.facet_manifest_integrity_verified_questions
            == diagnostics.facet_index_used_questions
        && diagnostics.facet_manifest_integrity_failure_count == 0
        && diagnostics.facet_failure_count == 0
}

pub(super) fn graph_v2_index_release_conditions_hold(
    diagnostics: &W4ExternalNoisyIndexDiagnostics,
) -> bool {
    diagnostics.graph_manifest_contract_verified_questions == diagnostics.index_used_questions
        && diagnostics.graph_selected_dependency_chain_verified_questions
            == diagnostics.index_used_questions
        && diagnostics.graph_manifest_generation_present_questions
            == diagnostics.index_used_questions
        && diagnostics.graph_revision_present_questions == diagnostics.index_used_questions
        && diagnostics.graph_scope_digest_present_questions == diagnostics.index_used_questions
        && diagnostics.graph_maintenance_required_questions == 0
        && diagnostics.graph_incident_questions == 0
        && diagnostics.graph_read_path_mutation_delta == 0
}

#[derive(Clone, Copy)]
pub(super) struct W4ExternalSuiteExpectation {
    pub(super) samples: usize,
    pub(super) questions: usize,
    pub(super) evidence_questions: usize,
    pub(super) shard_count: usize,
}

#[derive(Clone, Copy)]
pub(super) struct W4ExternalSuiteBaseline {
    pub(super) any_evidence_hit: usize,
    pub(super) all_evidence_hit: usize,
}

pub(super) fn w4_external_suite_expectation(suite: &str) -> Option<W4ExternalSuiteExpectation> {
    match suite {
        "locomo" => Some(W4ExternalSuiteExpectation {
            samples: 10,
            questions: 1986,
            evidence_questions: 1982,
            shard_count: 10,
        }),
        "longmemeval_oracle" | "longmemeval_s_cleaned" | "longmemeval_m_cleaned" => {
            Some(W4ExternalSuiteExpectation {
                samples: 500,
                questions: 500,
                evidence_questions: 500,
                shard_count: if suite == "longmemeval_m_cleaned" {
                    8
                } else {
                    1
                },
            })
        }
        _ => None,
    }
}

pub(super) fn evidence_hit_bps(hits: usize, evidence_questions: usize) -> u32 {
    if evidence_questions == 0 {
        return 0;
    }
    ((hits.saturating_mul(10_000)) / evidence_questions).min(u32::MAX as usize) as u32
}

pub(super) fn w4_external_suite_baseline(suite: &str) -> Option<W4ExternalSuiteBaseline> {
    match suite {
        "locomo" => Some(W4ExternalSuiteBaseline {
            any_evidence_hit: 297,
            all_evidence_hit: 189,
        }),
        "longmemeval_s_cleaned" => Some(W4ExternalSuiteBaseline {
            any_evidence_hit: 451,
            all_evidence_hit: 353,
        }),
        "longmemeval_m_cleaned" => Some(W4ExternalSuiteBaseline {
            any_evidence_hit: 104,
            all_evidence_hit: 33,
        }),
        _ => None,
    }
}

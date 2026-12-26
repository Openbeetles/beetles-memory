use bm_core::{Error, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};

use super::judges::{
    fixture_declares_w4_eval_recall, w4_1_candidate_pool_split_holds,
    w4_1_diagnostic_contract_holds, w4_missing_evidence_contract_holds,
};
use super::{
    MemoryBenchmarkBaseline, MemoryBenchmarkFailure, MemoryBenchmarkFixture,
    MemoryBenchmarkSemanticDimension, MemoryBenchmarkSemanticFailure,
};

pub(super) fn collect_json_files(root: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in
        fs::read_dir(root).map_err(|source| Error::io("memory_benchmark_fixture_list", source))?
    {
        let entry =
            entry.map_err(|source| Error::io("memory_benchmark_fixture_list_entry", source))?;
        let path = entry.path();
        if path.is_dir() {
            collect_json_files(&path, files)?;
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("json") {
            files.push(path);
        }
    }
    Ok(())
}

pub(super) fn validate_memory_benchmark_fixture(
    fixture: &MemoryBenchmarkFixture,
) -> Vec<MemoryBenchmarkFailure> {
    let mut failures = Vec::new();
    push_min_bps_failure(
        &mut failures,
        fixture,
        "accuracy_bps",
        fixture.metrics.accuracy_bps,
        fixture.thresholds.min_accuracy_bps,
    );
    push_min_bps_failure(
        &mut failures,
        fixture,
        "evidence_precision_bps",
        fixture.metrics.evidence_precision_bps,
        fixture.thresholds.min_evidence_precision_bps,
    );
    push_min_bps_failure(
        &mut failures,
        fixture,
        "projection_faithfulness_bps",
        fixture.metrics.projection_faithfulness_bps,
        fixture.thresholds.min_projection_faithfulness_bps,
    );
    push_max_u32_failure(
        &mut failures,
        fixture,
        "privacy_violation_count",
        fixture.metrics.privacy_violation_count,
        fixture.thresholds.max_privacy_violation_count,
    );
    push_max_u32_failure(
        &mut failures,
        fixture,
        "stale_memory_false_positive_count",
        fixture.metrics.stale_memory_false_positive_count,
        fixture.thresholds.max_stale_memory_false_positive_count,
    );
    push_min_bps_failure(
        &mut failures,
        fixture,
        "procedural_reuse_success_bps",
        fixture.metrics.procedural_reuse_success_bps,
        fixture.thresholds.min_procedural_reuse_success_bps,
    );
    push_max_u32_failure(
        &mut failures,
        fixture,
        "soul_regression_count",
        fixture.metrics.soul_regression_count,
        fixture.thresholds.max_soul_regression_count,
    );
    if let Some(max_latency_ms) = fixture.thresholds.max_latency_ms {
        push_max_u32_failure(
            &mut failures,
            fixture,
            "latency_ms",
            fixture.metrics.latency_ms,
            max_latency_ms,
        );
    }
    if let Some(max_token_budget) = fixture.thresholds.max_token_budget {
        push_max_u32_failure(
            &mut failures,
            fixture,
            "token_budget",
            fixture.metrics.token_budget,
            max_token_budget,
        );
    }
    if let Some(max_memory_bytes) = fixture.thresholds.max_memory_bytes {
        if fixture.metrics.memory_bytes > max_memory_bytes {
            failures.push(memory_benchmark_failure(
                fixture,
                "memory_bytes",
                format!(
                    "expected at most {}, got {}",
                    max_memory_bytes, fixture.metrics.memory_bytes
                ),
            ));
        }
    }
    failures.extend(validate_w4_eval_recall_fixture(fixture));
    failures
}

fn validate_w4_eval_recall_fixture(
    fixture: &MemoryBenchmarkFixture,
) -> Vec<MemoryBenchmarkFailure> {
    if !fixture_declares_w4_eval_recall(fixture) {
        return Vec::new();
    }

    let Some(eval) = fixture.eval_recall.as_ref() else {
        return vec![memory_benchmark_failure(
            fixture,
            "w4_eval_recall_contract",
            "w4_eval_recall fixture is declared but eval_recall payload is missing",
        )];
    };

    let mut missing = Vec::new();
    push_w4_missing(&mut missing, !eval.suite.trim().is_empty(), "suite");
    push_w4_missing(&mut missing, !eval.split.trim().is_empty(), "split");
    push_w4_missing(
        &mut missing,
        !eval.question_id.trim().is_empty(),
        "question_id",
    );
    push_w4_missing(
        &mut missing,
        !eval.question_type.trim().is_empty(),
        "question_type",
    );
    push_w4_missing(
        &mut missing,
        !eval.expected_evidence_refs.is_empty(),
        "expected_evidence_refs",
    );
    push_w4_missing(
        &mut missing,
        !eval.source_candidates.is_empty(),
        "source_candidates",
    );
    push_w4_missing(
        &mut missing,
        !eval.graph_anchor_candidates.is_empty(),
        "graph_anchor_candidates",
    );
    push_w4_missing(
        &mut missing,
        !eval.expanded_candidates.is_empty(),
        "expanded_candidates",
    );
    push_w4_missing(
        &mut missing,
        !eval.eval_candidate_pool.is_empty(),
        "eval_candidate_pool",
    );
    push_w4_missing(
        &mut missing,
        !eval.selected_candidates.is_empty(),
        "selected_candidates",
    );
    push_w4_missing(
        &mut missing,
        !eval.rendered_candidates.is_empty(),
        "rendered_candidates",
    );
    push_w4_missing(
        &mut missing,
        !eval.rendered_block_preview.trim().is_empty(),
        "rendered_block_preview",
    );
    push_w4_missing(
        &mut missing,
        !eval.rendered_evidence_refs.is_empty(),
        "rendered_evidence_refs",
    );
    push_w4_missing(
        &mut missing,
        !eval.evidence_ref_index.is_empty(),
        "evidence_ref_index",
    );
    let required_k = [5_usize, 10, 20, 50];
    for k in required_k {
        push_w4_missing(
            &mut missing,
            eval.metrics.recall_at_k.iter().any(|entry| entry.k == k),
            format!("recall_at_k:{k}"),
        );
    }
    push_w4_missing(
        &mut missing,
        w4_missing_evidence_contract_holds(fixture),
        "missing_evidence_refs",
    );
    push_w4_missing(
        &mut missing,
        eval.metrics.mrr_bps > 0
            || eval
                .metrics
                .recall_at_k
                .iter()
                .all(|entry| !entry.any_evidence_hit && entry.matched_evidence_refs.is_empty()),
        "mrr_bps",
    );
    push_w4_missing(
        &mut missing,
        w4_1_candidate_pool_split_holds(eval),
        "w4_1_candidate_pool_split",
    );
    push_w4_missing(
        &mut missing,
        w4_1_diagnostic_contract_holds(eval),
        "w4_1_diagnostics",
    );

    if missing.is_empty() {
        Vec::new()
    } else {
        vec![memory_benchmark_failure(
            fixture,
            "w4_eval_recall_contract",
            format!("missing or invalid {}", missing.join(", ")),
        )]
    }
}

fn push_w4_missing(missing: &mut Vec<String>, condition: bool, field: impl Into<String>) {
    if !condition {
        missing.push(field.into());
    }
}

pub(super) fn validate_memory_benchmark_semantics(
    fixture: &MemoryBenchmarkFixture,
) -> Vec<MemoryBenchmarkSemanticFailure> {
    let contract = &fixture.semantic_contract;
    if contract.is_empty() {
        return Vec::new();
    }

    let mut failures = Vec::new();
    if contract.dimensions.is_empty() {
        failures.push(memory_benchmark_semantic_failure(
            fixture,
            None,
            "semantic_dimension",
            "semantic contract must declare at least one gate dimension",
        ));
    }

    for required_key in &contract.required_keys {
        if !contract.provided_keys.contains(required_key) {
            failures.push(memory_benchmark_semantic_failure(
                fixture,
                None,
                "semantic_required_key",
                format!("missing required key {required_key}"),
            ));
        }
    }
    for forbidden_key in &contract.forbidden_keys {
        if contract.provided_keys.contains(forbidden_key) {
            failures.push(memory_benchmark_semantic_failure(
                fixture,
                None,
                "semantic_forbidden_key",
                format!("forbidden key {forbidden_key} is present"),
            ));
        }
    }
    for required_marker in &contract.required_markers {
        if !contract.observed_markers.contains(required_marker) {
            failures.push(memory_benchmark_semantic_failure(
                fixture,
                None,
                "semantic_required_marker",
                format!("missing required marker {required_marker}"),
            ));
        }
    }
    for forbidden_marker in &contract.forbidden_markers {
        if contract.observed_markers.contains(forbidden_marker) {
            failures.push(memory_benchmark_semantic_failure(
                fixture,
                None,
                "semantic_forbidden_marker",
                format!("forbidden marker {forbidden_marker} is present"),
            ));
        }
    }

    failures
}

pub(super) fn all_projection_fixtures_have_required_surface_context(
    fixtures: &[&MemoryBenchmarkFixture],
) -> bool {
    fixtures.iter().all(|fixture| {
        !fixture.scenario.expected_surfaces.is_empty()
            && !fixture.scenario.evidence_refs.is_empty()
            && fixture.metrics.projection_faithfulness_bps
                >= fixture.thresholds.min_projection_faithfulness_bps
            && fixture.metrics.privacy_violation_count
                <= fixture.thresholds.max_privacy_violation_count
    })
}

pub(super) fn push_missing(blocked_reasons: &mut Vec<String>, condition: bool, reason: &str) {
    if !condition {
        blocked_reasons.push(reason.to_string());
    }
}

pub(super) fn calculate_memory_benchmark_baseline(
    fixtures: &[MemoryBenchmarkFixture],
) -> MemoryBenchmarkBaseline {
    if fixtures.is_empty() {
        return MemoryBenchmarkBaseline::default();
    }
    let len = fixtures.len() as u32;
    MemoryBenchmarkBaseline {
        accuracy_bps: average_bps(fixtures.iter().map(|fixture| fixture.metrics.accuracy_bps)),
        evidence_precision_bps: average_bps(
            fixtures
                .iter()
                .map(|fixture| fixture.metrics.evidence_precision_bps),
        ),
        projection_faithfulness_bps: average_bps(
            fixtures
                .iter()
                .map(|fixture| fixture.metrics.projection_faithfulness_bps),
        ),
        privacy_violation_count: fixtures
            .iter()
            .map(|fixture| fixture.metrics.privacy_violation_count)
            .sum(),
        stale_memory_false_positive_count: fixtures
            .iter()
            .map(|fixture| fixture.metrics.stale_memory_false_positive_count)
            .sum(),
        procedural_reuse_success_bps: average_bps(
            fixtures
                .iter()
                .map(|fixture| fixture.metrics.procedural_reuse_success_bps),
        ),
        soul_regression_count: fixtures
            .iter()
            .map(|fixture| fixture.metrics.soul_regression_count)
            .sum(),
        latency_ms: fixtures
            .iter()
            .map(|fixture| fixture.metrics.latency_ms)
            .sum::<u32>()
            / len,
        token_budget: fixtures
            .iter()
            .map(|fixture| fixture.metrics.token_budget)
            .sum::<u32>()
            / len,
        memory_bytes: fixtures
            .iter()
            .map(|fixture| fixture.metrics.memory_bytes)
            .sum::<u64>()
            / fixtures.len() as u64,
    }
}

fn average_bps(values: impl Iterator<Item = u16>) -> u16 {
    let mut total = 0u32;
    let mut count = 0u32;
    for value in values {
        total += u32::from(value);
        count += 1;
    }
    if count == 0 {
        return 0;
    }
    (total / count) as u16
}

fn push_min_bps_failure(
    failures: &mut Vec<MemoryBenchmarkFailure>,
    fixture: &MemoryBenchmarkFixture,
    stage: &str,
    got: u16,
    min: u16,
) {
    if got < min {
        failures.push(memory_benchmark_failure(
            fixture,
            stage,
            format!("expected at least {min}, got {got}"),
        ));
    }
}

fn push_max_u32_failure(
    failures: &mut Vec<MemoryBenchmarkFailure>,
    fixture: &MemoryBenchmarkFixture,
    stage: &str,
    got: u32,
    max: u32,
) {
    if got > max {
        failures.push(memory_benchmark_failure(
            fixture,
            stage,
            format!("expected at most {max}, got {got}"),
        ));
    }
}

fn memory_benchmark_failure(
    fixture: &MemoryBenchmarkFixture,
    stage: impl Into<String>,
    reason: impl Into<String>,
) -> MemoryBenchmarkFailure {
    MemoryBenchmarkFailure {
        fixture_id: fixture.fixture_id.clone(),
        class: fixture.class,
        mode: fixture.mode,
        profile: fixture.profile,
        stage: stage.into(),
        reason: reason.into(),
    }
}

fn memory_benchmark_semantic_failure(
    fixture: &MemoryBenchmarkFixture,
    dimension: Option<MemoryBenchmarkSemanticDimension>,
    stage: impl Into<String>,
    reason: impl Into<String>,
) -> MemoryBenchmarkSemanticFailure {
    MemoryBenchmarkSemanticFailure {
        fixture_id: fixture.fixture_id.clone(),
        dimension,
        stage: stage.into(),
        reason: reason.into(),
    }
}

pub(super) fn memory_benchmark_suite_semantic_failure(
    dimension: Option<MemoryBenchmarkSemanticDimension>,
    stage: impl Into<String>,
    reason: impl Into<String>,
) -> MemoryBenchmarkSemanticFailure {
    MemoryBenchmarkSemanticFailure {
        fixture_id: "__suite__".to_string(),
        dimension,
        stage: stage.into(),
        reason: reason.into(),
    }
}

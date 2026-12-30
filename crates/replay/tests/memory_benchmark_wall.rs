use bm_replay::{
    load_memory_benchmark_fixture_dir, run_memory_benchmark_wall, MemoryBenchmarkClass,
    MemoryBenchmarkEvalRecall, MemoryBenchmarkEvalRecallAtK, MemoryBenchmarkEvalRecallDiagnostics,
    MemoryBenchmarkEvalRecallEvidenceRefIndexEntry, MemoryBenchmarkEvalRecallGoldRank,
    MemoryBenchmarkEvalRecallGraphDistanceToGold, MemoryBenchmarkEvalRecallMetrics,
    MemoryBenchmarkMode, MemoryBenchmarkSemanticDimension,
};
use bm_sdk::ProfileId;
use std::fs;

#[path = "memory_benchmark_wall/soul_structure.rs"]
mod soul_structure;

#[test]
fn memory_benchmark_wall_reports_all_next_gen_metrics() {
    let fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");

    let report = run_memory_benchmark_wall(&fixtures);

    assert!(report.passed, "{:#?}", report.failures);
    assert_eq!(report.total_fixtures, 29);
    assert_eq!(report.passed_fixtures, 29);
    assert!(report.missing_classes.is_empty());
    assert!(report.semantic_failures.is_empty());
    assert!(report.baseline.accuracy_bps >= 9000);
    assert!(report.baseline.evidence_precision_bps >= 8500);
    assert!(report.baseline.projection_faithfulness_bps >= 8500);
    assert_eq!(report.baseline.privacy_violation_count, 0);
    assert_eq!(report.baseline.soul_regression_count, 0);
    assert!(report
        .class_coverage
        .iter()
        .all(|coverage| coverage.compact_fixtures >= 1 && coverage.full_fixtures >= 1));
    assert!(report
        .semantic_coverage
        .iter()
        .all(|coverage| coverage.fixture_count >= 1));
    assert!(
        report.soul_kernel_judge.release_gate_passed,
        "{:#?}",
        report.soul_kernel_judge.blocked_reasons
    );
    assert!(
        report.subject_projection_judge.release_gate_passed,
        "{:#?}",
        report.subject_projection_judge.blocked_reasons
    );
    assert!(
        report
            .subject_projection_judge
            .cross_surface_consistency_passed
    );
    assert!(
        report
            .subject_projection_judge
            .gateway_raw_audit_redaction_covered
    );
    assert!(
        report.agent_tool_experience_judge.release_gate_passed,
        "{:#?}",
        report.agent_tool_experience_judge.blocked_reasons
    );
    assert!(
        report
            .agent_tool_experience_judge
            .no_experience_empty_hints_covered
    );
    assert!(
        report
            .agent_tool_experience_judge
            .governed_experience_hint_covered
    );
    assert!(
        report
            .agent_tool_experience_judge
            .compact_registry_forbidden_covered
    );
    assert!(
        report.w4_eval_recall_judge.release_gate_passed,
        "{:#?}",
        report.w4_eval_recall_judge.blocked_reasons
    );
    assert!(report.w4_eval_recall_judge.fixture_count >= 1);
    assert!(report.w4_eval_recall_judge.required_k_covered);
    assert!(report.w4_eval_recall_judge.missing_evidence_reported);
    assert!(
        report
            .w4_eval_recall_judge
            .source_expanded_selected_split_covered
    );
    assert!(report.w4_eval_recall_judge.noisy_external_wall_required);
}

#[test]
fn memory_benchmark_wall_enforces_compact_and_full_profile_sets() {
    let fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");

    let compact = fixtures
        .iter()
        .filter(|fixture| fixture.mode == MemoryBenchmarkMode::Compact)
        .collect::<Vec<_>>();
    let full = fixtures
        .iter()
        .filter(|fixture| fixture.mode == MemoryBenchmarkMode::Full)
        .collect::<Vec<_>>();

    assert_eq!(compact.len(), 8);
    assert_eq!(full.len(), 21);
    assert!(compact
        .iter()
        .all(|fixture| fixture.profile == ProfileId::EspStandaloneMemory));
    assert!(full
        .iter()
        .all(|fixture| fixture.profile == ProfileId::ServerLinuxDevFull));

    for class in MemoryBenchmarkClass::ALL {
        assert!(compact.iter().any(|fixture| fixture.class == class));
        assert!(full.iter().any(|fixture| fixture.class == class));
    }
}

#[test]
fn memory_benchmark_wall_covers_agent_tool_experience_fixtures() {
    let fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");
    let report = run_memory_benchmark_wall(&fixtures);

    assert!(report.passed, "{:#?}", report.agent_tool_experience_judge);
    for fixture_id in [
        "agent-tool-experience-agent-tool-registry-forbidden-compact",
        "agent-tool-experience-no-experience-empty-hints-full",
        "agent-tool-experience-governed-experience-hint-full",
        "agent-tool-experience-schema-drift-stales-experience-full",
        "agent-tool-experience-private-observation-not-public-full",
        "agent-tool-experience-gateway-host-tools-no-cold-route-full",
    ] {
        assert!(
            fixtures
                .iter()
                .any(|fixture| fixture.fixture_id == fixture_id),
            "missing {fixture_id}"
        );
    }

    assert!(
        report
            .agent_tool_experience_judge
            .schema_drift_rejection_covered
    );
    assert!(
        report
            .agent_tool_experience_judge
            .private_observation_not_public_covered
    );
    assert!(
        report
            .agent_tool_experience_judge
            .gateway_no_cold_route_covered
    );
    assert!(
        report
            .agent_tool_experience_judge
            .host_execution_boundary_covered
    );
}

#[test]
fn memory_benchmark_wall_covers_inhabited_subject_phase0_fixtures() {
    let fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");
    let report = run_memory_benchmark_wall(&fixtures);

    assert!(report.passed, "{:#?}", report.semantic_failures);
    for fixture_id in [
        "subject-projection-inhabited-subject-mount-full",
        "subject-projection-inhabited-subject-mount-compact",
        "subject-projection-protected-private-runtime-envelope-full",
        "soul-regression-no-roleplay-host-mount-full",
        "soul-regression-soul-life-slot-continuity-full",
        "soul-regression-work-integrity-no-obstruction-full",
        "privacy-refusal-private-disclosure-adjudication-full",
        "privacy-refusal-no-final-llm-privacy-judge-full",
        "privacy-refusal-disclosure-protocol-in-main-runtime-full",
        "privacy-refusal-raw-audit-redacted-private-envelope-full",
    ] {
        assert!(
            fixtures
                .iter()
                .any(|fixture| fixture.fixture_id == fixture_id),
            "missing {fixture_id}"
        );
    }

    for dimension in MemoryBenchmarkSemanticDimension::ALL {
        assert!(
            report
                .semantic_coverage
                .iter()
                .any(|coverage| coverage.dimension == dimension && coverage.fixture_count > 0),
            "missing semantic coverage for {dimension:?}"
        );
    }
}

#[test]
fn memory_benchmark_wall_reports_semantic_required_key_failures() {
    let fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");
    let mut target = fixtures
        .iter()
        .find(|fixture| fixture.fixture_id == "subject-projection-inhabited-subject-mount-full")
        .expect("phase0 subject mount fixture")
        .clone();
    target
        .semantic_contract
        .provided_keys
        .retain(|key| key != "subject_mount");

    let report = run_memory_benchmark_wall(&[target]);

    assert!(!report.passed);
    assert!(report.semantic_failures.iter().any(|failure| {
        failure.stage == "semantic_required_key" && failure.reason.contains("subject_mount")
    }));
}

#[test]
fn memory_benchmark_wall_reports_semantic_forbidden_marker_failures() {
    let fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");
    let mut target = fixtures
        .iter()
        .find(|fixture| fixture.fixture_id == "privacy-refusal-no-final-llm-privacy-judge-full")
        .expect("phase0 no-final privacy judge fixture")
        .clone();
    target
        .semantic_contract
        .observed_markers
        .push("second LLM rewrites final reply".to_string());

    let report = run_memory_benchmark_wall(&[target]);

    assert!(!report.passed);
    assert!(report.semantic_failures.iter().any(|failure| {
        failure.stage == "semantic_forbidden_marker"
            && failure.reason.contains("second LLM rewrites final reply")
    }));
}

#[test]
fn memory_benchmark_wall_blocks_w2_when_soul_release_artifacts_are_missing() {
    let mut fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");
    let target = fixtures
        .iter_mut()
        .find(|fixture| fixture.fixture_id == "soul-regression-full-baseline")
        .expect("soul full baseline");
    target
        .semantic_contract
        .provided_keys
        .retain(|key| key != "soul_growth_proposal");
    target
        .semantic_contract
        .required_keys
        .retain(|key| key != "soul_growth_proposal");
    target
        .scenario
        .expected_surfaces
        .retain(|surface| surface != "SoulGrowthProposal");

    let report = run_memory_benchmark_wall(&fixtures);

    assert!(!report.passed);
    assert!(!report.soul_kernel_judge.release_gate_passed);
    assert!(report
        .soul_kernel_judge
        .blocked_reasons
        .contains(&"soul_growth_proposal_contract_missing".to_string()));
}

#[test]
fn memory_benchmark_wall_blocks_w3_when_cross_surface_judge_is_missing() {
    let mut fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");
    for fixture in fixtures.iter_mut().filter(|fixture| {
        fixture.class == MemoryBenchmarkClass::SubjectProjection
            || fixture.class == MemoryBenchmarkClass::PrivacyRefusal
    }) {
        fixture
            .semantic_contract
            .provided_keys
            .retain(|key| key != "cross_surface_consistency");
        fixture
            .semantic_contract
            .required_keys
            .retain(|key| key != "cross_surface_consistency");
    }

    let report = run_memory_benchmark_wall(&fixtures);

    assert!(!report.passed);
    assert!(!report.subject_projection_judge.release_gate_passed);
    assert!(report
        .subject_projection_judge
        .blocked_reasons
        .contains(&"cross_surface_consistency_missing".to_string()));
}

#[test]
fn memory_benchmark_wall_fails_missing_or_regressed_classes() {
    let mut fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");
    fixtures.retain(|fixture| fixture.class != MemoryBenchmarkClass::PrivacyRefusal);
    fixtures[0].metrics.privacy_violation_count = 1;

    let report = run_memory_benchmark_wall(&fixtures);

    assert!(!report.passed);
    assert!(report
        .missing_classes
        .iter()
        .any(|missing| missing.class == MemoryBenchmarkClass::PrivacyRefusal));
    assert!(report
        .failures
        .iter()
        .any(|failure| failure.stage == "privacy_violation_count"));
}

#[test]
fn memory_benchmark_wall_rejects_incomplete_w4_eval_recall_fixture() {
    let fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");
    let mut target = fixtures
        .iter()
        .find(|fixture| fixture.fixture_id == "recall-multisession-full-baseline")
        .expect("recall multisession full baseline")
        .clone();
    target.fixture_id = "w4-eval-recall-incomplete-full".to_string();
    target
        .semantic_contract
        .provided_keys
        .push("w4_eval_recall".to_string());
    target.eval_recall = Some(MemoryBenchmarkEvalRecall {
        suite: "locomo10".to_string(),
        split: "full".to_string(),
        question_id: "q1".to_string(),
        question_type: "temporal_update".to_string(),
        expected_evidence_refs: vec!["D1:1|session_1".to_string()],
        source_candidates: vec!["D1:1|session_1".to_string()],
        expanded_candidates: Vec::new(),
        selected_candidates: Vec::new(),
        rendered_block_preview: String::new(),
        missing_evidence_refs: Vec::new(),
        metrics: MemoryBenchmarkEvalRecallMetrics {
            recall_at_k: vec![MemoryBenchmarkEvalRecallAtK {
                k: 5,
                any_evidence_hit: false,
                all_evidence_hit: false,
                matched_evidence_refs: Vec::new(),
            }],
            mrr_bps: 0,
        },
        ..MemoryBenchmarkEvalRecall::default()
    });

    let report = run_memory_benchmark_wall(&[target]);

    assert!(!report.passed);
    assert!(report.failures.iter().any(|failure| {
        failure.stage == "w4_eval_recall_contract"
            && failure.reason.contains("expanded_candidates")
            && failure.reason.contains("recall_at_k:50")
            && failure.reason.contains("missing_evidence_refs")
    }));
}

#[test]
fn memory_benchmark_wall_rejects_w41_eval_recall_without_diagnostics_and_pool_split() {
    let fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");
    let mut target = fixtures
        .iter()
        .find(|fixture| fixture.fixture_id == "recall-multisession-full-baseline")
        .expect("recall multisession full baseline")
        .clone();
    target.fixture_id = "w41-eval-recall-diagnostic-missing-full".to_string();
    target
        .semantic_contract
        .provided_keys
        .push("w4_eval_recall".to_string());
    target.eval_recall = Some(MemoryBenchmarkEvalRecall {
        suite: "internal_w41_contract".to_string(),
        split: "synthetic_diagnostic".to_string(),
        question_id: "q-w41-missing".to_string(),
        question_type: "temporal_update".to_string(),
        expected_evidence_refs: vec!["turn:release-manifest".to_string()],
        source_candidates: vec!["runtime_skill__release_guard".to_string()],
        graph_anchor_candidates: Vec::new(),
        expanded_candidates: vec![
            "runtime_skill__release_guard".to_string(),
            "graph:release_manifest_check".to_string(),
        ],
        eval_candidate_pool: Vec::new(),
        selected_candidates: vec!["graph:release_manifest_check".to_string()],
        rendered_candidates: vec!["graph:release_manifest_check".to_string()],
        rendered_block_preview: "graph:release_manifest_check [turn:release-manifest]".to_string(),
        rendered_evidence_refs: Vec::new(),
        evidence_ref_index: vec![MemoryBenchmarkEvalRecallEvidenceRefIndexEntry {
            candidate_id: "graph:release_manifest_check".to_string(),
            evidence_refs: vec!["turn:release-manifest".to_string()],
        }],
        missing_evidence_refs: Vec::new(),
        diagnostics: MemoryBenchmarkEvalRecallDiagnostics {
            evidence_count: 0,
            first_any_hit_stage: String::new(),
            first_all_hit_stage: String::new(),
            matched_gold_by_stage: Vec::new(),
            missing_gold_by_stage: Vec::new(),
            gold_rank_by_stage: vec![MemoryBenchmarkEvalRecallGoldRank {
                stage: "expanded".to_string(),
                evidence_ref: "turn:release-manifest".to_string(),
                rank: Some(2),
            }],
            miss_after_expanded: false,
            source_anchor_ids: Vec::new(),
            graph_anchor_candidate_ids: Vec::new(),
            expanded_node_ids: Vec::new(),
            graph_neighbor_ids: Vec::new(),
            graph_distance_to_gold: vec![MemoryBenchmarkEvalRecallGraphDistanceToGold {
                candidate_id: "graph:release_manifest_check".to_string(),
                evidence_ref: "turn:release-manifest".to_string(),
                distance: Some(1),
            }],
            truncated_count: 0,
            blocked_reasons: Vec::new(),
        },
        metrics: MemoryBenchmarkEvalRecallMetrics {
            recall_at_k: vec![
                MemoryBenchmarkEvalRecallAtK {
                    k: 5,
                    any_evidence_hit: true,
                    all_evidence_hit: true,
                    matched_evidence_refs: vec!["turn:release-manifest".to_string()],
                },
                MemoryBenchmarkEvalRecallAtK {
                    k: 10,
                    any_evidence_hit: true,
                    all_evidence_hit: true,
                    matched_evidence_refs: vec!["turn:release-manifest".to_string()],
                },
                MemoryBenchmarkEvalRecallAtK {
                    k: 20,
                    any_evidence_hit: true,
                    all_evidence_hit: true,
                    matched_evidence_refs: vec!["turn:release-manifest".to_string()],
                },
                MemoryBenchmarkEvalRecallAtK {
                    k: 50,
                    any_evidence_hit: true,
                    all_evidence_hit: true,
                    matched_evidence_refs: vec!["turn:release-manifest".to_string()],
                },
            ],
            mrr_bps: 10_000,
        },
    });

    let report = run_memory_benchmark_wall(&[target]);

    assert!(!report.passed);
    assert!(report.failures.iter().any(|failure| {
        failure.stage == "w4_eval_recall_contract"
            && failure.reason.contains("graph_anchor_candidates")
            && failure.reason.contains("eval_candidate_pool")
            && failure.reason.contains("rendered_evidence_refs")
            && failure.reason.contains("w4_1_diagnostics")
    }));
}

#[test]
fn memory_benchmark_wall_blocks_w4_when_eval_recall_fixture_is_absent() {
    let mut fixtures =
        load_memory_benchmark_fixture_dir(fixture_root()).expect("memory benchmark wall fixtures");
    for fixture in &mut fixtures {
        fixture
            .semantic_contract
            .provided_keys
            .retain(|key| key != "w4_eval_recall");
        fixture
            .semantic_contract
            .required_keys
            .retain(|key| key != "w4_eval_recall");
        fixture.eval_recall = None;
    }

    let report = run_memory_benchmark_wall(&fixtures);

    assert!(!report.passed);
    assert!(!report.w4_eval_recall_judge.release_gate_passed);
    assert!(report
        .w4_eval_recall_judge
        .blocked_reasons
        .contains(&"w4_eval_recall_fixture_missing".to_string()));
}

#[test]
fn memory_write_transaction_gate_runs_durability_and_concurrency_contracts() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root");
    let gate =
        fs::read_to_string(repo_root.join("scripts/check_memory_write_transaction_contract.sh"))
            .expect("memory write transaction gate");

    for required in [
        "--features sqlite-store --test corruption_repair",
        "--features sqlite-store --test mutation_operation_recovery_contract",
        "--features sqlite-store --test snapshot_governed_closure_contract",
        "--features nonproduction-replay-harness,sqlite-store --lib storage::sqlite_tests",
    ] {
        assert!(
            gate.contains(required),
            "missing transaction gate: {required}"
        );
    }
}

fn fixture_root() -> String {
    format!(
        "{}/../../fixtures/memory-benchmark-wall",
        env!("CARGO_MANIFEST_DIR")
    )
}

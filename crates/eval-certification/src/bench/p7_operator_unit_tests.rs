use super::*;

#[test]
fn soul_exact_contract_rejects_zero_test_cargo_success() {
    let exact = "runtime_lifecycle_contract";
    assert!(!p7_exact_test_stdout_passed(
        b"running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored;\n",
        exact,
    ));
    assert!(p7_exact_test_stdout_passed(
        b"running 1 test\ntest runtime_lifecycle_contract ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored;\n",
        exact,
    ));
}

fn expected_question(question_id: &str, question_index: usize) -> P7ExpectedQuestionIdentity {
    P7ExpectedQuestionIdentity {
        case_id: "case-1".to_string(),
        dataset_index: 0,
        question_index,
        question_id: question_id.to_string(),
        question: format!("question-{question_index}"),
        gold_sources: vec!["D1:1".to_string(), "D2:1".to_string()],
    }
}

fn detail_row(expected: &P7ExpectedQuestionIdentity) -> serde_json::Value {
    let first_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let second_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D2:1");
    let stage_diagnostics = serde_json::json!({
        "suite": "test_suite",
        "question_id": expected.question_id,
        "question_type": "multi_gold",
        "evidence_count": 2,
        "gold_evidence_refs": [first_group.clone(), second_group.clone()],
        "first_any_hit_stage": "expanded",
        "first_all_hit_stage": "expanded",
        "matched_gold_by_stage": [
            {"stage": "source", "evidence_refs": []},
            {"stage": "expanded", "evidence_refs": [first_group.clone(), second_group.clone()]},
            {"stage": "reranked", "evidence_refs": [first_group.clone(), second_group.clone()]},
            {"stage": "selected", "evidence_refs": [first_group.clone(), second_group.clone()]},
            {"stage": "rendered", "evidence_refs": [first_group.clone(), second_group.clone()]}
        ],
        "missing_gold_by_stage": [
            {"stage": "source", "evidence_refs": [first_group.clone(), second_group.clone()]},
            {"stage": "expanded", "evidence_refs": []},
            {"stage": "reranked", "evidence_refs": []},
            {"stage": "selected", "evidence_refs": []},
            {"stage": "rendered", "evidence_refs": []}
        ],
        "gold_rank_by_stage": [
            {"stage": "source", "evidence_ref": first_group.clone(), "rank": null},
            {"stage": "source", "evidence_ref": second_group.clone(), "rank": null},
            {"stage": "expanded", "evidence_ref": first_group.clone(), "rank": 1},
            {"stage": "expanded", "evidence_ref": second_group.clone(), "rank": 2},
            {"stage": "reranked", "evidence_ref": first_group.clone(), "rank": 1},
            {"stage": "reranked", "evidence_ref": second_group.clone(), "rank": 2},
            {"stage": "selected", "evidence_ref": first_group.clone(), "rank": 1},
            {"stage": "selected", "evidence_ref": second_group.clone(), "rank": 2},
            {"stage": "rendered", "evidence_ref": first_group.clone(), "rank": 1},
            {"stage": "rendered", "evidence_ref": second_group.clone(), "rank": 2}
        ],
        "miss_after_expanded": false,
        "truncated_count": 0,
        "blocked_reasons": [],
        "selected_candidate_ids": ["candidate-1", "candidate-2"],
        "rendered_candidate_ids": ["candidate-1", "candidate-2"]
    });
    let required_slices = [
        "facet_off",
        "rank_fusion_off",
        "coverage_selection_off",
        "delivery_relevance_fusion_off",
        "evidence_family_rotation_off",
        "render_capsule_off",
        "capsule_dedupe_off",
    ];
    let ablation_slices = required_slices
        .iter()
        .map(|name| ablation_slice(name))
        .collect::<Vec<_>>();
    let ablation_report = serde_json::json!({
        "method": "sdk_eval_recall_off_run_v1",
        "required_slices": required_slices,
        "delivery_contribution_proven": true,
        "render_growth": 0,
        "blocked_reasons": [],
        "slices": ablation_slices
    });
    let loss_ledger = serde_json::json!({
        "expanded_hit_selected_miss": [],
        "selected_hit_rendered_miss": [],
        "truncated_count": 0,
        "blocked_reasons": []
    });
    let graph_index_report = serde_json::json!({
        "used": false,
        "fallback_full_scan": false,
        "manifest_contract_verified": false,
        "selected_dependency_chain_verified": false,
        "full_scope_closure_verified": false,
        "manifest_generation_present": false,
        "graph_revision_present": false,
        "scope_digest_present": false,
        "maintenance_required": false,
        "incident_present": false,
        "read_path_mutation_delta": 0,
        "source_candidate_count": 0,
        "matched_source_anchor_count": 0,
        "unmatched_source_anchor_count": 0,
        "indexed_neighbor_count": 0,
        "index_doc_count": 0,
        "filtered_node_count": 0,
        "filtered_edge_count": 0,
        "filtered_backlink_count": 0,
        "failure_count": 0
    });
    let facet_index_report = serde_json::json!({
        "used": true,
        "report_only": false,
        "fallback_full_scan": false,
        "source_candidate_count": 0,
        "matched_source_candidate_count": 0,
        "posting_key_lookup_count": 1,
        "manifest_matched_posting_count": 1,
        "posting_doc_read_count": 1,
        "owner_key_lookup_count": 1,
        "owner_doc_read_count": 1,
        "exact_facet_match_count": 0,
        "expanded_facet_match_count": 0,
        "manifest_owner_doc_count": 0,
        "manifest_posting_doc_count": 0,
        "manifest_integrity_verified": true,
        "render_growth": 0,
        "failure_count": 0,
        "integrity_failure_count": 0
    });
    let index_diagnostics = serde_json::json!({
        "questions_with_index_report": 1,
        "index_used_questions": 0,
        "fallback_full_scan_questions": 0,
        "source_candidate_count": 0,
        "matched_source_anchor_count": 0,
        "unmatched_source_anchor_count": 0,
        "indexed_neighbor_count": 0,
        "filtered_node_count": 0,
        "filtered_edge_count": 0,
        "filtered_backlink_count": 0,
        "failure_count": 0,
        "graph_manifest_contract_verified_questions": 0,
        "graph_selected_dependency_chain_verified_questions": 0,
        "graph_full_scope_closure_verified_questions": 0,
        "graph_manifest_generation_present_questions": 0,
        "graph_revision_present_questions": 0,
        "graph_scope_digest_present_questions": 0,
        "graph_maintenance_required_questions": 0,
        "graph_incident_questions": 0,
        "graph_read_path_mutation_delta": 0,
        "facet_questions_with_index_report": 1,
        "facet_index_used_questions": 1,
        "facet_report_only_questions": 0,
        "facet_fallback_full_scan_questions": 0,
        "facet_source_candidate_count": 0,
        "facet_matched_source_candidate_count": 0,
        "facet_posting_key_lookup_count": 1,
        "facet_manifest_matched_posting_count": 1,
        "facet_posting_doc_read_count": 1,
        "facet_owner_key_lookup_count": 1,
        "facet_owner_doc_read_count": 1,
        "facet_zero_posting_key_lookup_questions": 0,
        "facet_clean_zero_hit_questions": 0,
        "facet_manifest_integrity_verified_questions": 1,
        "facet_manifest_integrity_failure_count": 0,
        "facet_exact_match_count": 0,
        "facet_expanded_match_count": 0,
        "facet_failure_count": 0
    });
    serde_json::json!({
        "schema_version": P7_DETAIL_SCHEMA_VERSION,
        "suite": "test_suite",
        "run_id": "test-run",
        "case_id": expected.case_id,
        "dataset_index": expected.dataset_index,
        "question_index": expected.question_index,
        "question_id": expected.question_id,
        "question": expected.question,
        "question_evaluation": P7QuestionEvaluationContract::from_canonical_gold_count(2),
        "metrics": {},
        "gold_sources": [first_group.clone(), second_group.clone()],
        "selected_sources": [first_group.clone(), second_group.clone()],
        "projection_selected_sources": [first_group.clone(), second_group.clone()],
        "candidate_sources": [first_group.clone(), second_group.clone()],
        "source_sources": [],
        "expanded_sources": [first_group.clone(), second_group.clone()],
        "reranked_sources": [first_group.clone(), second_group.clone()],
        "rendered_sources": [first_group.clone(), second_group.clone()],
        "sdk_stage_candidates": {
            "source": [],
            "expanded": [
                {"candidate_id": "candidate-1", "canonical_evidence_groups": [first_group.clone()]},
                {"candidate_id": "candidate-2", "canonical_evidence_groups": [second_group.clone()]}
            ],
            "reranked": [
                {"candidate_id": "candidate-1", "canonical_evidence_groups": [first_group.clone()]},
                {"candidate_id": "candidate-2", "canonical_evidence_groups": [second_group.clone()]}
            ],
            "eval_selected": [
                {"candidate_id": "candidate-1", "canonical_evidence_groups": [first_group.clone()]},
                {"candidate_id": "candidate-2", "canonical_evidence_groups": [second_group.clone()]}
            ],
            "eval_rendered": [
                {"candidate_id": "candidate-1", "canonical_evidence_groups": [first_group.clone()]},
                {"candidate_id": "candidate-2", "canonical_evidence_groups": [second_group.clone()]}
            ],
            "projection_selected": [
                {"candidate_id": "candidate-1", "canonical_evidence_groups": [first_group.clone()]},
                {"candidate_id": "candidate-2", "canonical_evidence_groups": [second_group.clone()]}
            ],
            "final_rendered": [
                {"candidate_id": "candidate-1", "canonical_evidence_groups": [first_group.clone()]},
                {"candidate_id": "candidate-2", "canonical_evidence_groups": [second_group.clone()]}
            ]
        },
        "graph_index_report": graph_index_report,
        "facet_index_report": facet_index_report,
        "index_diagnostics": index_diagnostics,
        "stage_diagnostics": stage_diagnostics,
        "ablation_report": ablation_report,
        "p7_loss_ledger": loss_ledger,
        "eval_delivery_report": delivery_report(),
        "final_projection_delivery_report": delivery_report(),
        "sdk_projection_delivery_manifest": projection_delivery_manifest(),
        "runner_projection_digest_observation": projection_delivery_observation(),
        "final_projection_integrity": {
            "checked_surfaces": ["prompt", "ui_api", "operator_raw", "gateway_raw_audit", "shared_fact_surface"],
            "surface_reports": [
                {"surface": "prompt", "protected_exact_echo_count": 0, "forbidden_marker_count": 0, "violation_count": 0, "passed": true},
                {"surface": "ui_api", "protected_exact_echo_count": 0, "forbidden_marker_count": 0, "violation_count": 0, "passed": true},
                {"surface": "operator_raw", "protected_exact_echo_count": 0, "forbidden_marker_count": 0, "violation_count": 0, "passed": true},
                {"surface": "gateway_raw_audit", "protected_exact_echo_count": 0, "forbidden_marker_count": 0, "violation_count": 0, "passed": true},
                {"surface": "shared_fact_surface", "protected_exact_echo_count": 0, "forbidden_marker_count": 0, "violation_count": 0, "passed": true}
            ],
            "blocked_source_count": 0,
            "redacted_source_count": 0,
            "raw_private_violation_count": 0,
            "passed": true
        },
        "privacy_report": {
            "passed": true,
            "private_raw_candidate_count": 0,
            "failures": []
        },
        "projection_delivery_proven": true,
        "evidence_ref_index": [
            {"candidate_id": "candidate-1", "canonical_evidence_groups": [first_group]},
            {"candidate_id": "candidate-2", "canonical_evidence_groups": [second_group]}
        ],
        "candidate_score_breakdown": [],
        "any_evidence_hit": true,
        "all_evidence_hit": true,
        "write_error": null,
        "recall_error": null
    })
}

fn no_gold_detail_row(expected: &P7ExpectedQuestionIdentity) -> serde_json::Value {
    let mut row = detail_row(expected);
    let empty_stage_matrix = serde_json::json!([
        {"stage": "source", "evidence_refs": []},
        {"stage": "expanded", "evidence_refs": []},
        {"stage": "reranked", "evidence_refs": []},
        {"stage": "selected", "evidence_refs": []},
        {"stage": "rendered", "evidence_refs": []}
    ]);
    row["question_evaluation"] =
        serde_json::to_value(P7QuestionEvaluationContract::from_canonical_gold_count(0))
            .expect("serialize no-gold question contract");
    row["gold_sources"] = serde_json::json!([]);
    row["ablation_report"]["slices"] = serde_json::json!([]);
    row["ablation_report"]["required_slices"] = serde_json::json!([]);
    row["ablation_report"]["delivery_contribution_proven"] = serde_json::json!(false);
    row["any_evidence_hit"] = serde_json::json!(false);
    row["all_evidence_hit"] = serde_json::json!(false);
    row["stage_diagnostics"]["question_type"] = serde_json::json!("no_gold");
    row["stage_diagnostics"]["evidence_count"] = serde_json::json!(0);
    row["stage_diagnostics"]["gold_evidence_refs"] = serde_json::json!([]);
    row["stage_diagnostics"]["first_any_hit_stage"] = serde_json::Value::Null;
    row["stage_diagnostics"]["first_all_hit_stage"] = serde_json::Value::Null;
    row["stage_diagnostics"]["matched_gold_by_stage"] = empty_stage_matrix.clone();
    row["stage_diagnostics"]["missing_gold_by_stage"] = empty_stage_matrix;
    row["stage_diagnostics"]["gold_rank_by_stage"] = serde_json::json!([]);
    row
}

fn ablation_slice(name: &str) -> serde_json::Value {
    let first_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let second_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D2:1");
    serde_json::json!({
        "name": name,
        "feature_enabled": false,
        "report_available": true,
        "delivery_contribution_proven": true,
        "candidate_boundary_proven": true,
        "delivery_affected_candidate_ids": ["candidate-2"],
        "delivery_affected_candidate_count": 1,
        "sdk_delivery_affected_candidate_count_claim": 1,
        "baseline_selected_evidence_refs": [first_group.clone(), second_group.clone()],
        "off_run_selected_evidence_refs": [first_group.clone()],
        "baseline_rendered_evidence_refs": [first_group.clone(), second_group.clone()],
        "off_run_rendered_evidence_refs": [first_group.clone()],
        "baseline_selected_candidate_ids": ["candidate-1", "candidate-2"],
        "off_run_selected_candidate_ids": ["candidate-1"],
        "baseline_rendered_candidate_ids": ["candidate-1", "candidate-2"],
        "off_run_rendered_candidate_ids": ["candidate-1"],
        "baseline_selected_candidates": [
            {"candidate_id": "candidate-1", "canonical_evidence_groups": [first_group.clone()]},
            {"candidate_id": "candidate-2", "canonical_evidence_groups": [second_group.clone()]}
        ],
        "off_run_selected_candidates": [
            {"candidate_id": "candidate-1", "canonical_evidence_groups": [first_group.clone()]}
        ],
        "baseline_rendered_candidates": [
            {"candidate_id": "candidate-1", "canonical_evidence_groups": [first_group.clone()]},
            {"candidate_id": "candidate-2", "canonical_evidence_groups": [second_group.clone()]}
        ],
        "off_run_rendered_candidates": [
            {"candidate_id": "candidate-1", "canonical_evidence_groups": [first_group]}
        ],
        "baseline_expanded_candidate_count": 2,
        "off_run_expanded_candidate_count": 2,
        "baseline_selected_candidate_count": 2,
        "off_run_selected_candidate_count": 1,
        "baseline_rendered_candidate_count": 2,
        "off_run_rendered_candidate_count": 1,
        "baseline_rendered_chars": 64,
        "off_run_rendered_chars": 32,
        "baseline_render_growth": 0,
        "off_run_render_growth": 0,
        "selected_evidence_hit_delta": 1,
        "rendered_evidence_hit_delta": 1,
        "selected_all_hit_lost": true,
        "rendered_all_hit_lost": true,
        "expanded_candidate_delta": 0,
        "selected_candidate_delta": 1,
        "rendered_candidate_delta": 1,
        "rendered_char_delta": 32,
        "render_growth": 0,
        "blocked_reasons": []
    })
}

fn delivery_report() -> serde_json::Value {
    let first_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let second_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D2:1");
    let first_opaque_reference = format!("opaque:evidence:{}", "a".repeat(64));
    let second_opaque_reference = format!("opaque:evidence:{}", "b".repeat(64));
    let first_visible_group = p7_canonical_groups(std::slice::from_ref(&first_opaque_reference))
        .into_iter()
        .next()
        .expect("canonical first visible group");
    let second_visible_group = p7_canonical_groups(std::slice::from_ref(&second_opaque_reference))
        .into_iter()
        .next()
        .expect("canonical second visible group");
    serde_json::json!({
        "schema_version": MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
        "owner": "sdk_recall_delivery",
        "selection_strategy": "profile_bounded_exact_evidence_coverage_with_relevance_fusion_v2",
        "render_strategy": "governed_evidence_capsule_v1",
        "selected_candidate_ids": ["candidate-1", "candidate-2"],
        "selection_decisions": [
            {
                "candidate_id": "candidate-1",
                "canonical_evidence_groups": [first_group.clone()],
                "evidence_family_groups": [],
                "selected": true,
                "drop_reason": null
            },
            {
                "candidate_id": "candidate-2",
                "canonical_evidence_groups": [second_group.clone()],
                "evidence_family_groups": [],
                "selected": true,
                "drop_reason": null
            }
        ],
        "rendered_capsules": [
            {
                "candidate_id": "candidate-1",
                "evidence_ref_views": [{"visibility": "governed_opaque", "reference": first_opaque_reference, "reason": "evidence_ref_governed_opaque"}],
                "visible_evidence_refs": [first_visible_group],
                "canonical_evidence_groups": [first_group],
                "source_locator_view": {"visibility": "governed_opaque", "reference": format!("opaque:governed-source:scope:{}:evidence_source_ref", "a".repeat(64)), "reason": "source_locator_governed_opaque"},
                "redaction_state": "public_runtime",
                "shared_fact_surface_allowed": true,
                "rendered_chars": 10
            },
            {
                "candidate_id": "candidate-2",
                "evidence_ref_views": [{"visibility": "governed_opaque", "reference": second_opaque_reference, "reason": "evidence_ref_governed_opaque"}],
                "visible_evidence_refs": [second_visible_group],
                "canonical_evidence_groups": [second_group],
                "source_locator_view": {"visibility": "governed_opaque", "reference": format!("opaque:governed-source:scope:{}:evidence_source_ref", "b".repeat(64)), "reason": "source_locator_governed_opaque"},
                "redaction_state": "public_runtime",
                "shared_fact_surface_allowed": true,
                "rendered_chars": 10
            }
        ],
        "covered_evidence_family_groups": [],
        "render_decisions": [],
        "render_budget_chars": 100,
        "rendered_chars": 20,
        "render_growth": 0,
        "integrity_failures": [],
        "delivery_drop_reasons": []
    })
}

fn projection_delivery_manifest() -> serde_json::Value {
    serde_json::json!({
        "schema_version": MEMORY_PROJECTION_DELIVERY_DIGEST_SCHEMA_VERSION,
        "system_memory_block_sha256": "3".repeat(64),
        "deterministic_envelope_sha256": "4".repeat(64),
        "exact_render_match": true,
        "capsule_entries": [
            {"owner_identity_token": projection_owner_identity_token('7'), "candidate_id": "candidate-1", "content_sha256": "1".repeat(64)},
            {"owner_identity_token": projection_owner_identity_token('8'), "candidate_id": "candidate-2", "content_sha256": "2".repeat(64)}
        ],
        "governed_block_entries": [
            {"owner_identity_token": projection_owner_identity_token('7'), "candidate_id": "candidate-1", "content_sha256": "1".repeat(64)},
            {"owner_identity_token": projection_owner_identity_token('8'), "candidate_id": "candidate-2", "content_sha256": "2".repeat(64)}
        ],
        "prompt_visible_entries": [
            {"owner_identity_token": projection_owner_identity_token('7'), "candidate_id": "candidate-1", "content_sha256": "1".repeat(64)},
            {"owner_identity_token": projection_owner_identity_token('8'), "candidate_id": "candidate-2", "content_sha256": "2".repeat(64)}
        ],
        "candidate_receipts": [
            {"owner_identity_token": projection_owner_identity_token('7'), "candidate_id": "candidate-1", "source_block_sha256": "5".repeat(64)},
            {"owner_identity_token": projection_owner_identity_token('8'), "candidate_id": "candidate-2", "source_block_sha256": "6".repeat(64)}
        ],
        "integrity_failures": []
    })
}

fn projection_delivery_observation() -> serde_json::Value {
    serde_json::json!({
        "schema_version": P7_RUNNER_PROJECTION_DIGEST_OBSERVATION_SCHEMA_VERSION,
        "system_memory_block_sha256": "3".repeat(64),
        "runtime_envelope_sha256": "4".repeat(64),
        "capsule_entries": [
            {"owner_identity_token": projection_owner_identity_token('7'), "candidate_id": "candidate-1", "content_sha256": "1".repeat(64)},
            {"owner_identity_token": projection_owner_identity_token('8'), "candidate_id": "candidate-2", "content_sha256": "2".repeat(64)}
        ],
        "governed_block_entries": [
            {"owner_identity_token": projection_owner_identity_token('7'), "candidate_id": "candidate-1", "content_sha256": "1".repeat(64)},
            {"owner_identity_token": projection_owner_identity_token('8'), "candidate_id": "candidate-2", "content_sha256": "2".repeat(64)}
        ],
        "prompt_visible_entries": [
            {"owner_identity_token": projection_owner_identity_token('7'), "candidate_id": "candidate-1", "content_sha256": "1".repeat(64)},
            {"owner_identity_token": projection_owner_identity_token('8'), "candidate_id": "candidate-2", "content_sha256": "2".repeat(64)}
        ],
        "candidate_receipts": [
            {"owner_identity_token": projection_owner_identity_token('7'), "candidate_id": "candidate-1", "source_block_sha256": "5".repeat(64)},
            {"owner_identity_token": projection_owner_identity_token('8'), "candidate_id": "candidate-2", "source_block_sha256": "6".repeat(64)}
        ]
    })
}

fn projection_owner_identity_token(digest_digit: char) -> String {
    format!(
        "{P7_PROJECTION_OWNER_IDENTITY_TOKEN_PREFIX}{}",
        digest_digit.to_string().repeat(64)
    )
}

fn remove_projection_manifest_entry(row: &mut serde_json::Value, index: usize) {
    for field in [
        "capsule_entries",
        "governed_block_entries",
        "prompt_visible_entries",
        "candidate_receipts",
    ] {
        row["sdk_projection_delivery_manifest"][field]
            .as_array_mut()
            .expect("projection delivery manifest entries")
            .remove(index);
    }
}

fn remove_projection_observation_entry(row: &mut serde_json::Value, index: usize) {
    for field in [
        "capsule_entries",
        "governed_block_entries",
        "prompt_visible_entries",
        "candidate_receipts",
    ] {
        row["runner_projection_digest_observation"][field]
            .as_array_mut()
            .expect("runner projection digest observation entries")
            .remove(index);
    }
}

fn write_detail(rows: &[serde_json::Value], name: &str) -> (PathBuf, String) {
    let path =
        std::env::temp_dir().join(format!("bm-p7-detail-{}-{name}.jsonl", std::process::id()));
    let mut bytes = Vec::new();
    for row in rows {
        bytes.extend(serde_json::to_vec(row).expect("serialize detail row"));
        bytes.push(b'\n');
    }
    fs::write(&path, &bytes).expect("write detail fixture");
    let digest = format!("{:x}", Sha256::digest(&bytes));
    (path, digest)
}

fn verify_rows(
    rows: &[serde_json::Value],
    expected: &[P7ExpectedQuestionIdentity],
    name: &str,
) -> Result<P7DetailAggregate> {
    let (path, digest) = write_detail(rows, name);
    let mut file = File::open(&path).expect("open detail fixture");
    let result = validate_p7_detail_file(
        &mut file,
        &digest,
        P7DetailValidationContext {
            suite: "test_suite",
            run_id: "test-run",
            detail_schema_version: P7_DETAIL_SCHEMA_VERSION,
            expected_questions: expected,
            expected_samples: 1,
        },
        &mut BTreeSet::new(),
        &mut BTreeSet::new(),
    );
    let _ = fs::remove_file(path);
    result
}

#[test]
fn detail_line_reader_accepts_max_and_rejects_max_plus_one_during_read() {
    let mut accepted = BufReader::new(std::io::Cursor::new(b"1234567\n".to_vec()));
    let mut line = Vec::new();
    assert_eq!(
        p7_read_bounded_line(&mut accepted, &mut line, 8).expect("exact line bound"),
        8
    );
    assert_eq!(line, b"1234567\n");

    let mut rejected = BufReader::new(std::io::Cursor::new(b"12345678\n".to_vec()));
    assert!(p7_read_bounded_line(&mut rejected, &mut line, 8).is_err());
    assert!(
        line.len() <= 8,
        "reader must reject before growing past the bound"
    );
}

#[test]
fn detail_metadata_admission_accepts_individual_exact_and_rejects_plus_one() {
    let mut exact = P7ArtifactReadLedger::default();
    exact
        .admit(
            Path::new("/detail-exact"),
            P7_MAX_DETAIL_ARTIFACT_BYTES,
            P7ArtifactReadKind::Detail,
        )
        .expect("individual detail exact boundary");

    let mut plus_one = P7ArtifactReadLedger::default();
    assert!(plus_one
        .admit(
            Path::new("/detail-plus-one"),
            P7_MAX_DETAIL_ARTIFACT_BYTES + 1,
            P7ArtifactReadKind::Detail,
        )
        .is_err());
}

#[test]
fn detail_metadata_admission_accepts_all_detail_exact_and_rejects_plus_one() {
    let mut exact = P7ArtifactReadLedger::default();
    for index in 0..4 {
        exact
            .admit(
                Path::new(match index {
                    0 => "/detail-0",
                    1 => "/detail-1",
                    2 => "/detail-2",
                    _ => "/detail-3",
                }),
                P7_MAX_DETAIL_ARTIFACT_BYTES,
                P7ArtifactReadKind::Detail,
            )
            .expect("all-detail exact boundary");
    }
    assert_eq!(
        exact.admitted_detail_bytes,
        P7_MAX_ALL_DETAIL_ARTIFACT_BYTES
    );
    assert!(exact
        .admit(Path::new("/detail-plus-one"), 1, P7ArtifactReadKind::Detail,)
        .is_err());
}

#[test]
fn global_metadata_admission_is_one_ten_gib_cohort_budget() {
    let mut exact = P7ArtifactReadLedger::default();
    exact
        .admit(
            Path::new("/cohort-exact"),
            P7_VERIFIER_MAX_GLOBAL_ARTIFACT_BYTES,
            P7ArtifactReadKind::Control,
        )
        .expect("global exact boundary");

    let mut plus_one = P7ArtifactReadLedger::default();
    assert!(plus_one
        .admit(
            Path::new("/cohort-plus-one"),
            P7_VERIFIER_MAX_GLOBAL_ARTIFACT_BYTES + 1,
            P7ArtifactReadKind::Control,
        )
        .is_err());
}

#[test]
fn shared_artifact_evidence_allows_only_one_full_read_pass() {
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!("bm-p7-shared-read-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("shared read root");
    let path = root.join("preflight.json");
    fs::write(&path, b"{\"run_id\":\"run-1\"}\n").expect("shared evidence fixture");
    let mut session = P7ArtifactReadSession::default();
    session
        .read_json::<serde_json::Value>(
            &path,
            &root,
            &root,
            None,
            P7ArtifactReadKind::Control,
            "p7_test_parse_shared_evidence",
        )
        .expect("first shared evidence full read");
    assert!(session
        .read_json::<serde_json::Value>(
            &path,
            &root,
            &root,
            None,
            P7ArtifactReadKind::Control,
            "p7_test_reparse_shared_evidence",
        )
        .is_err());
    let performance = session.ledger.performance(Duration::ZERO);
    assert_eq!(performance.unique_artifact_count, 1);
    assert_eq!(performance.full_read_pass_count, 1);
    assert_eq!(
        performance.admitted_artifact_bytes,
        performance.artifact_bytes_read
    );
    assert_eq!(performance.detail_artifact_bytes_read, 0);
    assert_eq!(performance.duplicate_artifact_count, 1);
    assert!(!performance.passed);
    drop(session);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn eight_shard_read_session_streams_dataset_once_and_each_bundle_artifact_once() {
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!("bm-p7-eight-shard-session-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let data_dir = root.join("data");
    let cohort_dir = root.join("results/runs/run-8");
    fs::create_dir_all(&data_dir).expect("eight-shard data dir");
    fs::create_dir_all(&cohort_dir).expect("eight-shard cohort dir");
    let dataset = data_dir.join("dataset.json");
    fs::write(&dataset, b"{\"dataset\":\"shared\"}\n").expect("shared dataset");

    let mut session = P7ArtifactReadSession::default();
    session
        .read_raw(
            &dataset,
            &data_dir,
            &root,
            None,
            P7ArtifactReadKind::Dataset,
        )
        .expect("single shared dataset stream");
    for shard_index in 0..8 {
        for (suffix, kind) in [
            ("commit.json", P7ArtifactReadKind::Control),
            ("summary.json", P7ArtifactReadKind::Summary),
            ("jsonl", P7ArtifactReadKind::Detail),
        ] {
            let path = cohort_dir.join(format!("locomo.shard-{shard_index}-of-8.{suffix}"));
            fs::write(&path, format!("shard={shard_index};kind={suffix}\n"))
                .expect("shard artifact");
            session
                .read_raw(&path, &cohort_dir, &root, None, kind)
                .expect("single shard artifact stream");
        }
    }

    session.verify_retained().expect("retained artifact set");
    let receipt = session.lifecycle_receipt("eight_shard_fixture");
    assert_eq!(receipt.unique_artifact_count, 25);
    assert_eq!(receipt.full_read_pass_count, 25);
    assert_eq!(receipt.duplicate_artifact_count, 0);
    assert!(receipt.detail_artifact_bytes_read > 0);
    assert!(receipt.passed);
    drop(session);
    fs::remove_dir_all(root).expect("remove eight-shard fixture");
}

#[cfg(unix)]
#[test]
fn read_session_rejects_hard_link_alias_before_second_full_read() {
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!("bm-p7-hard-link-read-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("hard-link read root");
    let first = root.join("first.json");
    let alias = root.join("alias.json");
    fs::write(
        &first,
        br#"{"run_id":"run-1"}
"#,
    )
    .expect("hard-link fixture");
    fs::hard_link(&first, &alias).expect("hard-link alias");

    let mut session = P7ArtifactReadSession::default();
    session
        .read_json::<serde_json::Value>(
            &first,
            &root,
            &root,
            None,
            P7ArtifactReadKind::Control,
            "p7_test_parse_hard_link_source",
        )
        .expect("first physical artifact read");
    assert!(session
        .read_json::<serde_json::Value>(
            &alias,
            &root,
            &root,
            None,
            P7ArtifactReadKind::Control,
            "p7_test_parse_hard_link_alias",
        )
        .is_err());
    let performance = session.performance(Duration::ZERO);
    assert_eq!(performance.unique_artifact_count, 1);
    assert_eq!(performance.full_read_pass_count, 1);
    assert_eq!(performance.duplicate_artifact_count, 1);
    assert!(!performance.passed);

    drop(session);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn read_session_rejects_same_path_and_noncanonical_alias_before_second_full_read() {
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!("bm-p7-path-alias-read-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("path alias read root");
    let path = root.join("artifact.json");
    fs::write(&path, b"{}\n").expect("path alias fixture");

    let mut session = P7ArtifactReadSession::default();
    session
        .read_raw(&path, &root, &root, None, P7ArtifactReadKind::Control)
        .expect("first path read");
    assert!(session
        .read_raw(&path, &root, &root, None, P7ArtifactReadKind::Control)
        .is_err());
    let noncanonical = root.join(".").join("artifact.json");
    assert!(session
        .read_raw(
            &noncanonical,
            &root,
            &root,
            None,
            P7ArtifactReadKind::Control,
        )
        .is_err());
    let performance = session.performance(Duration::ZERO);
    assert_eq!(performance.unique_artifact_count, 1);
    assert_eq!(performance.full_read_pass_count, 1);
    assert_eq!(performance.duplicate_artifact_count, 2);

    drop(session);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn read_session_rejects_artifact_modified_during_streaming() {
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!("bm-p7-stream-mutation-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("stream mutation root");
    let path = root.join("artifact.bin");
    fs::write(&path, b"stable bytes\n").expect("stream mutation fixture");

    let mut session = P7ArtifactReadSession::default();
    let result = session.read_with(
        &path,
        &root,
        &root,
        None,
        P7ArtifactReadKind::Control,
        |reader, _| {
            let mut first = [0_u8; 1];
            reader.read_exact(&mut first).map_err(|source| Error::Io {
                source,
                stage: "p7_test_read_before_stream_mutation",
            })?;
            fs::write(&path, b"changed bytes with a different length\n").map_err(|source| {
                Error::Io {
                    source,
                    stage: "p7_test_mutate_streamed_artifact",
                }
            })?;
            std::io::copy(reader, &mut std::io::sink()).map_err(|source| Error::Io {
                source,
                stage: "p7_test_finish_mutated_stream",
            })?;
            Ok(())
        },
    );
    assert!(result.is_err());

    drop(session);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn current_operator_rejects_non_retained_test_process_launch() {
    assert!(attest_p7_current_verifier_execution().is_err());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the trusted Linux release-profile execution gate"]
fn p7_sealed_execution_identity_binds_memfd_bytes_to_release_manifest() {
    use std::os::unix::fs::PermissionsExt;

    assert_eq!(P7_OPERATOR_BUILD_PROFILE, "release");
    let source = fs::canonicalize(std::env::current_exe().expect("test executable"))
        .expect("canonical test executable");
    let source_identity = crate::p7_secure_fs::P7RetainedFile::open_executable(&source)
        .expect("retain release test executable")
        .hash_once()
        .expect("hash release test executable");
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!(
            "bm-p7-sealed-identity-{}-{nonce}",
            std::process::id()
        ));
    let release = root.join(&source_identity.sha256);
    fs::create_dir_all(&release).expect("create content-addressed release");
    let executable_name = source
        .file_name()
        .and_then(|name| name.to_str())
        .expect("test executable name");
    let executable = release.join(executable_name);
    fs::copy(&source, &executable).expect("copy release test executable");
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o555))
        .expect("set release executable mode");
    let mut build_features = p7_operator_build_features();
    build_features.sort();
    build_features.dedup();
    let manifest = P7VerifierReleaseManifest {
        schema_version: P7_VERIFIER_RELEASE_MANIFEST_SCHEMA_VERSION.to_string(),
        executable_file_name: executable_name.to_string(),
        executable_sha256: source_identity.sha256.clone(),
        build_profile: P7_OPERATOR_BUILD_PROFILE.to_string(),
        build_features,
        verification_policy_contract: P7_VERIFICATION_POLICY_CONTRACT.to_string(),
        verification_schema_version: P7_VERIFICATION_RECEIPT_SCHEMA_VERSION.to_string(),
        source_anchor_sha256: P7_EMBEDDED_OPERATOR_BUILD_FINGERPRINT.to_string(),
        frozen_anchor_sha256: P7_FROZEN_ANCHOR_SHA256.to_string(),
        anchor_generator_receipt_sha256: P7_FROZEN_ANCHOR_GENERATOR_RECEIPT_SHA256.to_string(),
    };
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest).expect("serialize manifest");
    manifest_bytes.push(b'\n');
    fs::write(
        release.join(P7_VERIFIER_RELEASE_MANIFEST_FILE_NAME),
        manifest_bytes,
    )
    .expect("write release manifest");

    let mut retained = crate::p7_secure_fs::P7RetainedFile::open_executable(&executable)
        .expect("retain published verifier");
    let args = vec![
        "bench::p7_operator_unit_tests::p7_sealed_execution_identity_child".to_string(),
        "--exact".to_string(),
        "--ignored".to_string(),
        "--nocapture".to_string(),
    ];
    let (mut command, guard, _) = retained
        .executable_command(&args)
        .expect("build sealed verifier command");
    let output = command.output().expect("run sealed verifier child");
    drop(guard);
    assert!(
        output.status.success(),
        "status={:?} stdout={} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = fs::remove_dir_all(root);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "subprocess child"]
fn p7_sealed_execution_identity_child() {
    let expected_sha256 =
        std::env::var("BM_P7_RETAINED_EXECUTABLE_SHA256").expect("launcher executable SHA256");
    let mut authority = attest_p7_current_verifier_execution()
        .expect("sealed execution must bind to release manifest");
    let identity = authority.identity();
    assert_eq!(identity.operator_executable_sha256, expected_sha256);
    authority
        .verify_retained()
        .expect("retained release manifest and locator");
}

#[test]
fn retained_session_rejects_same_byte_current_path_file_id_replacement() {
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!(
            "bm-p7-retained-path-replacement-{}",
            std::process::id()
        ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("replacement test root");
    let path = root.join("artifact.bin");
    let replacement = root.join("replacement.bin");
    fs::write(&path, b"stable\n").expect("initial artifact");
    fs::write(&replacement, b"stable\n").expect("same-byte replacement");

    let mut session = P7ArtifactReadSession::default();
    session
        .read_raw(&path, &root, &root, None, P7ArtifactReadKind::Control)
        .expect("initial retained read");
    let retained_identity = session.retained[0].artifact.identity.clone();

    fs::remove_file(&path).expect("unlink retained path");
    fs::rename(&replacement, &path).expect("install same-byte replacement");
    let current_owner = P7RetainedDirectoryOwner::open_root(&root)
        .expect("open replacement owner without following reparse points");
    let current = current_owner
        .open_existing_file("artifact.bin")
        .expect("open replacement without following reparse points");
    assert_ne!(
        p7_platform_file_identity(&current).expect("replacement file identity"),
        retained_identity
    );
    assert!(session.verify_retained().is_err());

    drop(session);
    let _ = fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn retained_session_rejects_parent_directory_replacement() {
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!("bm-p7-retained-parent-swap-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("results/runs/run-1")).expect("retained cohort path");
    let cohort = root.join("results/runs/run-1");
    let artifact = cohort.join("artifact.json");
    fs::write(&artifact, b"{}\n").expect("retained parent artifact");

    let mut session = P7ArtifactReadSession::default();
    session
        .read_json::<serde_json::Value>(
            &artifact,
            &cohort,
            &root,
            None,
            P7ArtifactReadKind::Control,
            "p7_test_parent_swap_parse",
        )
        .expect("initial retained parent read");

    let displaced = root.join("results/runs/run-1.displaced");
    fs::rename(&cohort, &displaced).expect("displace retained cohort directory");
    fs::create_dir(&cohort).expect("install replacement cohort directory");
    fs::write(cohort.join("artifact.json"), b"{}\n").expect("replacement artifact");
    assert!(session.verify_retained().is_err());

    drop(session);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn retained_session_accepts_exact_length_and_rejects_one_byte_growth() {
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!("bm-p7-retained-growth-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("growth test root");
    let exact = root.join("exact.bin");
    fs::write(&exact, b"exact").expect("exact fixture");
    let mut exact_session = P7ArtifactReadSession::default();
    exact_session
        .read_raw(&exact, &root, &root, None, P7ArtifactReadKind::Control)
        .expect("exact admitted length");
    exact_session
        .verify_retained()
        .expect("exact retained file");

    let growing = root.join("growing.bin");
    fs::write(&growing, b"exact").expect("growth fixture");
    let mut growth_session = P7ArtifactReadSession::default();
    let result = growth_session.read_with(
        &growing,
        &root,
        &root,
        None,
        P7ArtifactReadKind::Control,
        |reader, admitted_len| {
            let mut admitted = vec![0_u8; admitted_len as usize];
            reader
                .read_exact(&mut admitted)
                .map_err(|source| Error::Io {
                    source,
                    stage: "p7_test_read_admitted_growth_bytes",
                })?;
            let mut writer =
                fs::OpenOptions::new()
                    .append(true)
                    .open(&growing)
                    .map_err(|source| Error::Io {
                        source,
                        stage: "p7_test_open_growth_writer",
                    })?;
            use std::io::Write as _;
            writer.write_all(b"+").map_err(|source| Error::Io {
                source,
                stage: "p7_test_append_growth_byte",
            })?;
            Ok(())
        },
    );
    assert!(result.is_err());

    drop(exact_session);
    drop(growth_session);
    let _ = fs::remove_dir_all(root);
}

fn test_shard_expectation(run_id: &str) -> P7ShardBundleExpectation {
    P7ShardBundleExpectation {
        run_id: run_id.to_string(),
        suite: "locomo".to_string(),
        shard_index: 0,
        shard_total: 1,
        limit: None,
        question_limit: None,
        question_index: None,
        build: P7RunnerBuildIdentity {
            sdk_build_fingerprint: "1".repeat(64),
            runner_build_fingerprint: "2".repeat(64),
            runner_lock_fingerprint: "3".repeat(64),
            executable_sha256: "4".repeat(64),
            build_profile: "release".to_string(),
        },
        release: P7PublishedReleaseIdentity {
            gate_attestation_sha256: "5".repeat(64),
            release_metadata_sha256: "6".repeat(64),
            gate_source_fingerprint: "7".repeat(64),
            gate_source_manifest_sha256: "8".repeat(64),
            gate_ids: P7_REQUIRED_RELEASE_GATE_IDS
                .iter()
                .map(|gate| (*gate).to_string())
                .collect(),
            ..P7PublishedReleaseIdentity::default()
        },
        execution_kind: P7ProducerExecutionKind::CohortShard,
        cohort_admission_sha256: "9".repeat(64),
    }
}

#[test]
fn shard_bundle_owner_classifies_absent_and_uncommitted_partial_pair() {
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!("bm-p7-shard-partial-pair-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let cohort = root.join("results/runs/run-1");
    fs::create_dir_all(&cohort).expect("partial pair cohort");
    let expectation = test_shard_expectation("run-1");
    assert!(matches!(
        verify_p7_shard_bundle_with_receipt(&root, &expectation)
            .expect("absent shard bundle")
            .0,
        P7ShardBundleState::Absent
    ));

    fs::write(cohort.join("locomo.shard-0-of-1.summary.json"), b"{}\n").expect("partial summary");
    assert!(matches!(
        verify_p7_shard_bundle_with_receipt(&root, &expectation)
            .expect("uncommitted summary")
            .0,
        P7ShardBundleState::Uncommitted(P7UncommittedShardBundle {
            summary_present: true,
            detail_present: false,
        })
    ));
    fs::remove_file(cohort.join("locomo.shard-0-of-1.summary.json"))
        .expect("remove partial summary fixture");
    fs::write(cohort.join("locomo.shard-0-of-1.jsonl"), b"{}\n").expect("partial detail");
    assert!(matches!(
        verify_p7_shard_bundle_with_receipt(&root, &expectation)
            .expect("uncommitted detail")
            .0,
        P7ShardBundleState::Uncommitted(P7UncommittedShardBundle {
            summary_present: false,
            detail_present: true,
        })
    ));

    let _ = fs::remove_dir_all(root);
}

#[test]
fn merged_resume_rejects_giant_json_before_parse_allocation() {
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!("bm-p7-merged-giant-json-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let cohort = root.join("results/runs/run-1");
    fs::create_dir_all(&cohort).expect("giant merged cohort");
    let merged = cohort.join("locomo.merged.summary.json");
    let file = File::create(&merged).expect("giant merged fixture");
    file.set_len(P7_MAX_CONTROL_JSON_BYTES + 1)
        .expect("sparse giant merged fixture");
    assert!(
        verify_p7_merged_resume_with_receipt(&root, "run-1", "locomo", &serde_json::json!({}),)
            .expect("uncommitted giant summary is ignored")
            .0
            .is_none()
    );

    let commit = P7MergedBundleCommit {
        schema_version: P7_MERGED_BUNDLE_COMMIT_SCHEMA_VERSION.to_string(),
        run_id: "run-1".to_string(),
        suite: "locomo".to_string(),
        summary_file: "locomo.merged.summary.json".to_string(),
        summary_bytes: P7_MAX_CONTROL_JSON_BYTES + 1,
        summary_sha256: "a".repeat(64),
    };
    fs::write(
        cohort.join("locomo.merged.commit.json"),
        serde_json::to_vec(&commit).expect("serialize merged commit"),
    )
    .expect("publish merged commit fixture");
    assert!(
        verify_p7_merged_resume_with_receipt(&root, "run-1", "locomo", &serde_json::json!({}),)
            .is_err()
    );

    let _ = fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn retained_session_rejects_current_path_symlink_replacement() {
    use std::os::unix::fs::symlink;

    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!("bm-p7-retained-symlink-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("symlink replacement root");
    let path = root.join("artifact.bin");
    let replacement = root.join("replacement.bin");
    fs::write(&path, b"stable\n").expect("initial artifact");
    fs::write(&replacement, b"stable\n").expect("replacement target");

    let mut session = P7ArtifactReadSession::default();
    session
        .read_raw(&path, &root, &root, None, P7ArtifactReadKind::Control)
        .expect("initial retained read");
    fs::remove_file(&path).expect("unlink retained path");
    symlink(&replacement, &path).expect("install symlink replacement");
    assert!(session.verify_retained().is_err());

    drop(session);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn final_wall_fresh_rss_revalidation_rejects_post_admission_evidence_replacement() {
    let root = fs::canonicalize(std::env::temp_dir())
        .expect("canonical temp root")
        .join(format!(
            "bm-p7-post-admission-rss-replacement-{}",
            std::process::id()
        ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("RSS replacement root");
    let admission = root.join(P7_COHORT_ADMISSION_FILE_NAME);
    fs::write(&admission, b"admitted\n").expect("admission fixture");

    for artifact_name in [
        P7_MAXIMUM_RSS_MEASUREMENT_FILE_NAME,
        "trusted-dataset.json",
        "maximum-rss-detail.jsonl",
        "runner.stdout.log",
        "runner.time.log",
    ] {
        let artifact = root.join(artifact_name);
        let original = format!("original-{artifact_name}\n");
        fs::write(&artifact, original.as_bytes()).expect("original RSS evidence");
        let expected_sha256 = format!("{:x}", Sha256::digest(original.as_bytes()));

        let mut admission_session = P7ArtifactReadSession::default();
        admission_session
            .read_raw(&admission, &root, &root, None, P7ArtifactReadKind::Control)
            .expect("cohort admission read");
        admission_session
            .verify_retained()
            .expect("admission remained stable");

        fs::write(&artifact, format!("replaced-{artifact_name}\n"))
            .expect("replace admitted RSS evidence");
        let mut final_wall_session = P7ArtifactReadSession::default();
        assert!(
            final_wall_session
                .read_raw(
                    &artifact,
                    &root,
                    &root,
                    Some(&expected_sha256),
                    P7ArtifactReadKind::Control,
                )
                .is_err(),
            "final wall accepted replaced {artifact_name} after admission"
        );
    }

    let _ = fs::remove_dir_all(root);
}

#[test]
fn detail_recomputation_accepts_exact_final_projection_facts() {
    let expected = expected_question("q-1", 0);
    let aggregate = verify_rows(&[detail_row(&expected)], &[expected], "valid")
        .expect("exact detail should verify");

    assert_eq!(aggregate.questions, 1);
    assert_eq!(aggregate.stage_hit_counts.rendered_all_evidence_hit, 1);
    assert_eq!(
        aggregate
            .facet_ablation
            .evidence_family_rotation_selected_all_hit_loss_count
            .get("evidence_family_rotation_off"),
        Some(&1)
    );
    assert_eq!(
        aggregate
            .p7_production_delivery
            .projection_delivery_proof_questions,
        1
    );
}

#[test]
fn no_gold_question_is_typed_not_applicable_and_excluded_from_evidence_metrics() {
    let mut expected = expected_question("q-no-gold", 0);
    expected.gold_sources.clear();
    let row = no_gold_detail_row(&expected);

    let aggregate = verify_rows(&[row], &[expected], "no-gold")
        .expect("typed no-gold detail should verify without ablation");

    assert_eq!(aggregate.questions, 1);
    assert_eq!(aggregate.evidence_questions, 0);
    assert_eq!(aggregate.any_evidence_hit, 0);
    assert_eq!(aggregate.all_evidence_hit, 0);
    assert_eq!(aggregate.facet_ablation.questions_with_ablation_report, 0);
    assert_eq!(
        aggregate
            .w4_1_diagnostics
            .question_type_counts
            .get("no_gold"),
        Some(&1)
    );
}

#[test]
fn no_gold_question_rejects_ablation_and_missing_typed_contract() {
    let mut expected = expected_question("q-no-gold-invalid", 0);
    expected.gold_sources.clear();

    let mut with_ablation = no_gold_detail_row(&expected);
    with_ablation["ablation_report"] = serde_json::json!({});
    assert!(verify_rows(
        &[with_ablation],
        std::slice::from_ref(&expected),
        "no-gold-with-ablation"
    )
    .is_err());

    let mut missing_contract = no_gold_detail_row(&expected);
    missing_contract
        .as_object_mut()
        .expect("detail object")
        .remove("question_evaluation");
    assert!(verify_rows(&[missing_contract], &[expected], "no-gold-missing-contract").is_err());
}

#[test]
fn no_gold_question_rejects_each_contradictory_ablation_claim() {
    let mut expected = expected_question("q-no-gold-contradiction", 0);
    expected.gold_sources.clear();

    for (field, value) in [
        ("required_slices", serde_json::json!(["facet_off"])),
        ("delivery_contribution_proven", serde_json::json!(true)),
        ("render_growth", serde_json::json!(1)),
        ("blocked_reasons", serde_json::json!(["unexpected"])),
    ] {
        let mut row = no_gold_detail_row(&expected);
        row["ablation_report"][field] = value;
        assert!(
            verify_rows(
                std::slice::from_ref(&row),
                std::slice::from_ref(&expected),
                field
            )
            .is_err(),
            "no-gold contract accepted contradictory {field}"
        );
    }
}

#[test]
fn detail_recomputation_rejects_raw_capsule_source_locator_view() {
    let expected = expected_question("q-raw-locator", 0);
    let mut row = detail_row(&expected);
    row["final_projection_delivery_report"]["rendered_capsules"][0]["source_locator_view"] = serde_json::json!({
        "visibility": "governed_opaque",
        "reference": "external_eval:D1:1",
        "reason": "source_locator_governed_opaque"
    });

    assert!(verify_rows(&[row], &[expected], "raw-capsule-locator").is_err());
}

#[test]
fn detail_recomputation_rejects_url_evidence_locator_view() {
    let expected = expected_question("q-url-evidence-locator", 0);
    let mut row = detail_row(&expected);
    row["final_projection_delivery_report"]["rendered_capsules"][0]["evidence_ref_views"][0]
        ["reference"] = serde_json::json!("https://example.test/raw");

    assert!(verify_rows(&[row], &[expected], "url-evidence-locator").is_err());
}

#[test]
fn detail_recomputation_rejects_absolute_path_evidence_locator_view() {
    let expected = expected_question("q-path-evidence-locator", 0);
    let mut row = detail_row(&expected);
    row["final_projection_delivery_report"]["rendered_capsules"][0]["evidence_ref_views"][0]
        ["reference"] = serde_json::json!("/private/raw/evidence");

    assert!(verify_rows(&[row], &[expected], "path-evidence-locator").is_err());
}

#[test]
fn detail_recomputation_rejects_forged_evidence_visibility() {
    let expected = expected_question("q-forged-evidence-visibility", 0);
    let mut row = detail_row(&expected);
    row["final_projection_delivery_report"]["rendered_capsules"][0]["evidence_ref_views"][0]
        ["visibility"] = serde_json::json!("public_citation");

    assert!(verify_rows(&[row], &[expected], "forged-evidence-visibility").is_err());
}

#[test]
fn detail_recomputation_rejects_missing_locator_reference_field() {
    let expected = expected_question("q-missing-locator-reference", 0);
    let mut row = detail_row(&expected);
    row["final_projection_delivery_report"]["rendered_capsules"][0]["evidence_ref_views"][0]
        .as_object_mut()
        .expect("typed evidence locator view")
        .remove("reference");

    assert!(verify_rows(&[row], &[expected], "missing-locator-reference").is_err());
}

#[test]
fn detail_recomputation_requires_visible_refs_to_match_safe_views_exactly() {
    let expected = expected_question("q-visible-ref-mismatch", 0);
    let mut row = detail_row(&expected);
    row["final_projection_delivery_report"]["rendered_capsules"][0]["visible_evidence_refs"] =
        serde_json::json!([]);

    assert!(verify_rows(&[row], &[expected], "visible-ref-mismatch").is_err());
}

#[test]
fn detail_recomputation_rejects_cross_subject_shared_fact_eligibility() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["final_projection_delivery_report"]["rendered_capsules"][0]["redaction_state"] =
        serde_json::json!("shared_with_subject");

    let aggregate = verify_rows(&[row], &[expected], "forged-shared-fact-eligibility")
        .expect("privacy violation must remain measurable for the release gate");

    assert_eq!(aggregate.p7_production_delivery.privacy_leak_count, 1);
}

#[test]
fn detail_recomputation_rejects_privacy_pass_with_validator_failures() {
    let expected = expected_question("q-privacy-validator-failure", 0);
    let mut row = detail_row(&expected);
    row["privacy_report"]["passed"] = serde_json::json!(true);
    row["privacy_report"]["private_raw_candidate_count"] = serde_json::json!(0);
    row["privacy_report"]["failures"] = serde_json::json!(["redaction_failed"]);

    assert!(verify_rows(&[row], &[expected], "privacy-validator-failure").is_err());
}

#[test]
fn detail_recomputation_requires_typed_shared_fact_eligibility() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["final_projection_delivery_report"]["rendered_capsules"][0]
        .as_object_mut()
        .expect("rendered capsule")
        .remove("shared_fact_surface_allowed");

    assert!(verify_rows(&[row], &[expected], "missing-shared-fact-eligibility").is_err());
}

#[test]
fn detail_recomputation_attributes_projection_only_loss_to_final_rendered() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["rendered_sources"] =
        serde_json::json!([bm_core::memory::canonical_recall_evidence_group(
            "external_eval:D1:1"
        )]);
    row["sdk_stage_candidates"]["final_rendered"] = serde_json::json!([{
        "candidate_id": "candidate-1",
        "canonical_evidence_groups": [
            bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1")
        ]
    }]);
    row["final_projection_delivery_report"]["rendered_capsules"]
        .as_array_mut()
        .expect("final rendered capsules")
        .pop();
    remove_projection_manifest_entry(&mut row, 1);
    remove_projection_observation_entry(&mut row, 1);
    row["all_evidence_hit"] = serde_json::json!(false);

    let aggregate = verify_rows(&[row], &[expected], "projection-only-loss")
        .expect("projection-only loss should be independently attributed");

    assert_eq!(
        aggregate
            .p7_loss_ledger
            .eval_selected_hit_rendered_miss_evidence,
        0
    );
    assert_eq!(
        aggregate
            .p7_loss_ledger
            .selected_hit_final_rendered_miss_questions,
        1
    );
    assert_eq!(
        aggregate
            .p7_loss_ledger
            .selected_hit_final_rendered_miss_evidence,
        1
    );
}

#[test]
fn detail_recomputation_separates_eval_to_projection_selection_loss() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    let first_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    row["projection_selected_sources"] = serde_json::json!([first_group.clone()]);
    row["rendered_sources"] = serde_json::json!([first_group.clone()]);
    let one_projection_candidate = serde_json::json!([{
        "candidate_id": "candidate-1",
        "canonical_evidence_groups": [first_group]
    }]);
    row["sdk_stage_candidates"]["projection_selected"] = one_projection_candidate.clone();
    row["sdk_stage_candidates"]["final_rendered"] = one_projection_candidate;
    row["final_projection_delivery_report"]["selected_candidate_ids"] =
        serde_json::json!(["candidate-1"]);
    row["final_projection_delivery_report"]["selection_decisions"][1]["selected"] =
        serde_json::json!(false);
    row["final_projection_delivery_report"]["selection_decisions"][1]["drop_reason"] =
        serde_json::json!("profile_budget_exhausted");
    row["final_projection_delivery_report"]["rendered_capsules"]
        .as_array_mut()
        .expect("final rendered capsules")
        .pop();
    remove_projection_manifest_entry(&mut row, 1);
    remove_projection_observation_entry(&mut row, 1);
    row["all_evidence_hit"] = serde_json::json!(false);

    let aggregate = verify_rows(&[row], &[expected], "projection-selection-loss")
        .expect("projection selection loss should be independently attributed");

    assert_eq!(
        aggregate
            .p7_loss_ledger
            .eval_selected_hit_projection_selected_miss_evidence,
        1
    );
    assert_eq!(
        aggregate
            .p7_loss_ledger
            .selected_hit_final_rendered_miss_evidence,
        0
    );
}

#[test]
fn detail_recomputation_rejects_duplicate_and_missing_identity() {
    let first = expected_question("q-1", 0);
    let second = expected_question("q-2", 1);
    let row = detail_row(&first);

    assert!(verify_rows(
        &[row.clone(), row.clone()],
        &[first.clone(), second.clone()],
        "duplicate"
    )
    .is_err());
    assert!(verify_rows(&[row], &[first, second], "missing").is_err());
}

#[test]
fn detail_recomputation_counts_canonical_gold_groups_not_raw_duplicates() {
    let mut expected = expected_question("q-1", 0);
    expected.gold_sources = vec!["D1:1".to_string(), "D1:1".to_string(), "D2:1".to_string()];
    let row = detail_row(&expected);

    let aggregate = verify_rows(&[row], &[expected], "duplicate-gold-locator")
        .expect("duplicate raw locators must collapse to canonical gold groups");

    assert_eq!(
        aggregate.w4_1_diagnostics.evidence_count_buckets.get("2_3"),
        Some(&1)
    );
    assert_eq!(
        aggregate
            .w4_1_diagnostics
            .question_type_counts
            .get("multi_gold"),
        Some(&1)
    );
}

#[test]
fn detail_recomputation_rejects_forged_multi_gold_refs() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["ablation_report"]["slices"][0]["off_run_selected_evidence_refs"] =
        serde_json::json!(["external_eval:D1:1", "external_eval:D2:1"]);

    assert!(verify_rows(&[row], &[expected], "multi-gold-forgery").is_err());
}

#[test]
fn ablation_accepts_governed_off_run_candidate_in_report_wide_evidence_index() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    let first_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let second_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D2:1");
    let mut full_groups = vec![first_group.clone(), second_group.clone()];
    full_groups.sort();
    let slice = &mut row["ablation_report"]["slices"][0];
    let off_run_selected = serde_json::json!([{
        "candidate_id": "candidate-off-run",
        "canonical_evidence_groups": full_groups.clone()
    }]);
    let off_run_rendered = serde_json::json!([{
        "candidate_id": "candidate-off-run",
        "canonical_evidence_groups": [first_group.clone()]
    }]);
    slice["off_run_selected_candidate_ids"] = serde_json::json!(["candidate-off-run"]);
    slice["off_run_rendered_candidate_ids"] = serde_json::json!(["candidate-off-run"]);
    slice["off_run_selected_candidates"] = off_run_selected;
    slice["off_run_rendered_candidates"] = off_run_rendered;
    slice["off_run_selected_evidence_refs"] =
        serde_json::json!([first_group.clone(), second_group.clone()]);
    slice["off_run_rendered_evidence_refs"] = serde_json::json!([first_group.clone()]);
    slice["delivery_affected_candidate_ids"] =
        serde_json::json!(["candidate-1", "candidate-2", "candidate-off-run"]);
    slice["delivery_affected_candidate_count"] = serde_json::json!(3);
    slice["sdk_delivery_affected_candidate_count_claim"] = serde_json::json!(3);
    row["evidence_ref_index"]
        .as_array_mut()
        .expect("evidence index")
        .push(serde_json::json!({
            "candidate_id": "candidate-off-run",
            "canonical_evidence_groups": full_groups
        }));

    verify_rows(&[row], &[expected], "off-run-report-wide-index")
        .expect("report-wide evidence index must include governed off-run candidates");
}

#[test]
fn ablation_rejects_off_run_candidate_missing_from_report_wide_evidence_index() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    let first_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let slice = &mut row["ablation_report"]["slices"][0];
    let off_run_candidate = serde_json::json!([{
        "candidate_id": "candidate-off-run",
        "canonical_evidence_groups": [first_group]
    }]);
    slice["off_run_selected_candidate_ids"] = serde_json::json!(["candidate-off-run"]);
    slice["off_run_rendered_candidate_ids"] = serde_json::json!(["candidate-off-run"]);
    slice["off_run_selected_candidates"] = off_run_candidate.clone();
    slice["off_run_rendered_candidates"] = off_run_candidate;
    slice["delivery_affected_candidate_ids"] =
        serde_json::json!(["candidate-1", "candidate-2", "candidate-off-run"]);
    slice["delivery_affected_candidate_count"] = serde_json::json!(3);
    slice["sdk_delivery_affected_candidate_count_claim"] = serde_json::json!(3);

    assert!(verify_rows(&[row], &[expected], "off-run-index-missing").is_err());
}

#[test]
fn authoritative_evidence_index_rejects_reordered_or_empty_candidate_ids() {
    let expected = expected_question("q-1", 0);
    let mut reordered = detail_row(&expected);
    reordered["evidence_ref_index"]
        .as_array_mut()
        .expect("evidence index")
        .reverse();
    assert!(verify_rows(
        &[reordered],
        std::slice::from_ref(&expected),
        "reordered-evidence-index"
    )
    .is_err());

    let mut empty_id = detail_row(&expected);
    empty_id["evidence_ref_index"][0]["candidate_id"] = serde_json::json!("");
    assert!(verify_rows(&[empty_id], &[expected], "empty-evidence-index-id").is_err());
}

#[test]
fn ablation_rejects_empty_selected_evidence_binding() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    let slice = &mut row["ablation_report"]["slices"][0];
    slice["off_run_selected_candidates"][0]["canonical_evidence_groups"] = serde_json::json!([]);
    slice["off_run_selected_evidence_refs"] = serde_json::json!([]);

    assert!(verify_rows(&[row], &[expected], "empty-selected-evidence").is_err());
}

#[test]
fn detail_recomputation_rejects_one_ablation_candidate_claiming_two_golds() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    let first_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let second_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D2:1");
    let forged_candidate = serde_json::json!([{
        "candidate_id": "candidate-1",
        "canonical_evidence_groups": [first_group.clone(), second_group.clone()]
    }]);
    row["evidence_ref_index"][0]["canonical_evidence_groups"] =
        serde_json::json!([first_group.clone(), second_group.clone()]);
    let slice = &mut row["ablation_report"]["slices"][0];
    slice["off_run_selected_candidates"] = forged_candidate.clone();
    slice["off_run_rendered_candidates"] = forged_candidate;
    slice["off_run_selected_evidence_refs"] =
        serde_json::json!([first_group.clone(), second_group.clone()]);
    slice["off_run_rendered_evidence_refs"] = serde_json::json!([first_group, second_group]);
    slice["selected_evidence_hit_delta"] = serde_json::json!(0);
    slice["rendered_evidence_hit_delta"] = serde_json::json!(0);
    slice["selected_all_hit_lost"] = serde_json::json!(false);
    slice["rendered_all_hit_lost"] = serde_json::json!(false);
    slice["delivery_contribution_proven"] = serde_json::json!(false);
    slice["delivery_affected_candidate_ids"] = serde_json::json!(["candidate-1", "candidate-2"]);
    slice["delivery_affected_candidate_count"] = serde_json::json!(2);

    assert!(accumulate_p7_ablation(&mut P7DetailAggregate::default(), &row, &expected,).is_err());
}

#[test]
fn loss_recomputation_rejects_one_selected_candidate_claiming_two_golds() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    let first_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let second_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D2:1");
    row["sdk_stage_candidates"]["eval_selected"] = serde_json::json!([{
        "candidate_id": "candidate-1",
        "canonical_evidence_groups": [first_group, second_group]
    }]);

    assert!(accumulate_p7_loss(&mut P7DetailAggregate::default(), &row, &expected).is_err());
}

#[test]
fn loss_recomputation_rejects_forged_candidate_rank_and_drop_reason() {
    let group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let expanded = vec![P7CandidateEvidence {
        candidate_id: "candidate-1".to_string(),
        canonical_evidence_groups: vec![group.clone()],
    }];
    let expected_groups = BTreeSet::from([group.clone()]);
    let delivery = serde_json::json!({
        "selection_decisions": [{
            "candidate_id": "candidate-1",
            "selected": false,
            "drop_reason": "ProfileBudgetExhausted"
        }],
        "render_decisions": []
    });
    let valid_entry = serde_json::json!({
        "canonical_evidence_group": group,
        "expanded_matches": [{"candidate_id": "candidate-1", "rank": 1}],
        "reranked_matches": [{"candidate_id": "candidate-1", "rank": 1}],
        "selected_matches": [],
        "rendered_matches": [],
        "selection_losses": [{
            "candidate_id": "candidate-1",
            "drop_reason": "ProfileBudgetExhausted"
        }],
        "render_losses": []
    });
    assert!(validate_p7_loss_entries(
        std::slice::from_ref(&valid_entry),
        &expected_groups,
        &expanded,
        &expanded,
        &[],
        &[],
        &delivery,
    )
    .is_ok());

    let mut forged_rank = valid_entry.clone();
    forged_rank["expanded_matches"][0]["rank"] = serde_json::json!(2);
    assert!(validate_p7_loss_entries(
        &[forged_rank],
        &expected_groups,
        &expanded,
        &expanded,
        &[],
        &[],
        &delivery,
    )
    .is_err());

    let mut forged_reason = valid_entry;
    forged_reason["selection_losses"][0]["drop_reason"] =
        serde_json::json!("DuplicateEvidenceGroup");
    assert!(validate_p7_loss_entries(
        &[forged_reason],
        &expected_groups,
        &expanded,
        &expanded,
        &[],
        &[],
        &delivery,
    )
    .is_err());
}

#[test]
fn detail_recomputation_rejects_one_candidate_claiming_two_gold_groups() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    let first_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let second_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D2:1");
    row["final_projection_delivery_report"]["selected_candidate_ids"] =
        serde_json::json!(["candidate-1"]);
    row["final_projection_delivery_report"]["selection_decisions"] = serde_json::json!([{
        "candidate_id": "candidate-1",
        "canonical_evidence_groups": [first_group.clone(), second_group.clone()],
        "evidence_family_groups": [],
        "selected": true,
        "drop_reason": null
    }]);
    row["final_projection_delivery_report"]["rendered_capsules"] = serde_json::json!([{
        "candidate_id": "candidate-1",
        "evidence_ref_views": [],
        "visible_evidence_refs": [],
        "canonical_evidence_groups": [first_group.clone(), second_group.clone()],
        "source_locator_view": {"visibility": "governed_opaque", "reference": format!("opaque:governed-source:scope:{}:evidence_source_ref", "c".repeat(64)), "reason": "source_locator_governed_opaque"},
        "redaction_state": "public_runtime",
        "shared_fact_surface_allowed": true,
        "rendered_chars": 20
    }]);
    row["projection_selected_sources"] =
        serde_json::json!([first_group.clone(), second_group.clone()]);
    row["rendered_sources"] = serde_json::json!([first_group, second_group]);
    remove_projection_manifest_entry(&mut row, 1);

    assert!(verify_rows(&[row], &[expected], "one-candidate-two-golds").is_err());
}

#[test]
fn detail_recomputation_rejects_forged_stage_arrays_when_raw_sdk_candidates_disagree() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["sdk_stage_candidates"]["eval_selected"] = serde_json::json!([{
        "candidate_id": "candidate-1",
        "canonical_evidence_groups": [
            bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1")
        ]
    }]);

    assert!(verify_rows(&[row], &[expected], "forged-stage-array").is_err());
}

#[test]
fn detail_recomputation_rejects_multi_gold_stage_claim_from_one_candidate() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    let first_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let second_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D2:1");
    let one_candidate = serde_json::json!([{
        "candidate_id": "candidate-1",
        "canonical_evidence_groups": [first_group.clone(), second_group.clone()]
    }]);
    row["evidence_ref_index"] = one_candidate.clone();
    for stage in ["expanded", "reranked", "eval_selected", "eval_rendered"] {
        row["sdk_stage_candidates"][stage] = one_candidate.clone();
    }
    for field in ["expanded_sources", "reranked_sources", "selected_sources"] {
        row[field] = serde_json::json!([first_group.clone(), second_group.clone()]);
    }
    row["eval_delivery_report"]["selected_candidate_ids"] = serde_json::json!(["candidate-1"]);
    row["eval_delivery_report"]["selection_decisions"] = serde_json::json!([{
        "candidate_id": "candidate-1",
        "canonical_evidence_groups": [first_group.clone(), second_group.clone()],
        "evidence_family_groups": [],
        "selected": true,
        "drop_reason": null
    }]);
    row["eval_delivery_report"]["rendered_capsules"] = serde_json::json!([{
        "candidate_id": "candidate-1",
        "evidence_ref_views": [],
        "visible_evidence_refs": [],
        "canonical_evidence_groups": [first_group, second_group],
        "source_locator_view": {"visibility": "governed_opaque", "reference": format!("opaque:governed-source:scope:{}:evidence_source_ref", "d".repeat(64)), "reason": "source_locator_governed_opaque"},
        "redaction_state": "public_runtime",
        "shared_fact_surface_allowed": true,
        "rendered_chars": 20
    }]);
    row["stage_diagnostics"]["selected_candidate_ids"] = serde_json::json!(["candidate-1"]);
    row["stage_diagnostics"]["rendered_candidate_ids"] = serde_json::json!(["candidate-1"]);

    assert!(verify_rows(&[row], &[expected], "one-candidate-stage-all-hit").is_err());
}

#[test]
fn detail_recomputation_requires_exact_disabled_ablation_slice_set() {
    let expected = expected_question("q-1", 0);

    let mut duplicate = detail_row(&expected);
    duplicate["ablation_report"]["slices"][6]["name"] = serde_json::json!("facet_off");
    assert!(verify_rows(
        &[duplicate],
        std::slice::from_ref(&expected),
        "duplicate-ablation-slice"
    )
    .is_err());

    let mut enabled = detail_row(&expected);
    enabled["ablation_report"]["slices"][0]["feature_enabled"] = serde_json::json!(true);
    assert!(verify_rows(
        &[enabled],
        std::slice::from_ref(&expected),
        "enabled-ablation-slice"
    )
    .is_err());

    let mut missing_raw_chars = detail_row(&expected);
    missing_raw_chars["ablation_report"]["slices"][0]
        .as_object_mut()
        .expect("ablation slice")
        .remove("off_run_rendered_chars");
    assert!(verify_rows(
        &[missing_raw_chars],
        &[expected],
        "missing-ablation-raw-chars"
    )
    .is_err());
}

#[test]
fn canonical_exact_group_does_not_parse_composite_external_locator() {
    let gold = vec!["D1:1".to_string(), "D2:1".to_string()];
    let composite = vec!["external_eval:D1:1|D2:1".to_string()];

    assert!(!p7_any_gold_hit(&gold, &composite));
    assert!(!p7_all_gold_hit(&gold, &composite));
    assert_eq!(
        p7_gold_group_hit_count(&p7_canonical_groups(&gold), &composite),
        0
    );
}

#[test]
fn final_delivery_join_keeps_opaque_canonical_groups_without_recovering_locators() {
    let opaque_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let report = serde_json::json!({
        "rendered_capsules": [{
            "candidate_id": "candidate-1",
            "canonical_evidence_groups": [opaque_group.clone()]
        }]
    });

    assert_eq!(
        p7_rendered_sources_from_delivery(&report).expect("opaque final delivery"),
        vec![opaque_group]
    );
}

#[test]
fn deterministic_gold_matching_consumes_each_candidate_and_gold_at_most_once() {
    let gold = vec!["D1:1".to_string(), "D2:1".to_string()];
    let first_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D1:1");
    let second_group = bm_core::memory::canonical_recall_evidence_group("external_eval:D2:1");
    let multi_group_candidate = P7CandidateEvidence {
        candidate_id: "candidate-b".to_string(),
        canonical_evidence_groups: vec![first_group.clone(), second_group.clone()],
    };

    let one_candidate = p7_match_gold_groups(&gold, std::slice::from_ref(&multi_group_candidate));
    assert_eq!(one_candidate.len(), 1);

    let candidates = vec![
        multi_group_candidate,
        P7CandidateEvidence {
            candidate_id: "candidate-a".to_string(),
            canonical_evidence_groups: vec![first_group],
        },
    ];
    let mut reversed = candidates.clone();
    reversed.reverse();
    let expected = p7_match_gold_groups(&gold, &candidates);
    assert_eq!(expected.len(), 2);
    assert_eq!(p7_match_gold_groups(&gold, &reversed), expected);
}

#[test]
fn detail_recomputation_rejects_forged_rendered_ablation_and_raw_numeric_facts() {
    let expected = expected_question("q-1", 0);
    let mut forged_rendered = detail_row(&expected);
    forged_rendered["ablation_report"]["slices"][0]["rendered_evidence_hit_delta"] =
        serde_json::json!(0);
    assert!(verify_rows(
        &[forged_rendered],
        std::slice::from_ref(&expected),
        "rendered-forgery"
    )
    .is_err());

    let mut forged_count = detail_row(&expected);
    forged_count["ablation_report"]["slices"][0]["off_run_rendered_candidate_count"] =
        serde_json::json!(2);
    assert!(verify_rows(
        &[forged_count],
        std::slice::from_ref(&expected),
        "count-forgery"
    )
    .is_err());

    let mut forged_growth = detail_row(&expected);
    forged_growth["ablation_report"]["slices"][0]["off_run_render_growth"] = serde_json::json!(1);
    assert!(verify_rows(&[forged_growth], &[expected], "growth-forgery").is_err());
}

#[test]
fn detail_recomputation_rejects_tampered_sdk_ablation_candidate_identity() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["ablation_report"]["slices"][0]["off_run_selected_candidate_ids"] =
        serde_json::json!(["candidate-2"]);

    assert!(verify_rows(
        &[row],
        std::slice::from_ref(&expected),
        "candidate-id-forgery"
    )
    .is_err());

    let mut count_claim = detail_row(&expected);
    count_claim["ablation_report"]["slices"][0]["sdk_delivery_affected_candidate_count_claim"] =
        serde_json::json!(2);
    assert!(verify_rows(&[count_claim], &[expected], "candidate-count-forgery").is_err());
}

#[test]
fn detail_recomputation_rejects_tampered_raw_index_report() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    accumulate_p7_index_diagnostics(&mut P7DetailAggregate::default(), &row)
        .expect("untampered raw reports");
    row["graph_index_report"]["source_candidate_count"] = serde_json::json!(999);

    assert!(accumulate_p7_index_diagnostics(&mut P7DetailAggregate::default(), &row).is_err());
}

#[test]
fn detail_recomputation_rejects_tampered_graph_v2_integrity_facts() {
    let expected = expected_question("q-1", 0);
    let mut selected_chain = detail_row(&expected);
    selected_chain["graph_index_report"]["used"] = serde_json::json!(true);
    selected_chain["index_diagnostics"]["index_used_questions"] = serde_json::json!(1);
    accumulate_p7_index_diagnostics(&mut P7DetailAggregate::default(), &selected_chain)
        .expect("untampered graph v2 diagnostics");
    selected_chain["graph_index_report"]["selected_dependency_chain_verified"] =
        serde_json::json!(true);
    assert!(
        accumulate_p7_index_diagnostics(&mut P7DetailAggregate::default(), &selected_chain)
            .is_err()
    );

    let mut read_mutation = detail_row(&expected);
    read_mutation["graph_index_report"]["read_path_mutation_delta"] = serde_json::json!(1);
    assert!(
        accumulate_p7_index_diagnostics(&mut P7DetailAggregate::default(), &read_mutation).is_err()
    );
}

#[test]
fn unused_graph_metadata_is_not_counted_as_used_graph_proof() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["graph_index_report"]["manifest_contract_verified"] = serde_json::json!(true);
    row["graph_index_report"]["selected_dependency_chain_verified"] = serde_json::json!(true);
    row["graph_index_report"]["full_scope_closure_verified"] = serde_json::json!(true);
    row["graph_index_report"]["manifest_generation_present"] = serde_json::json!(true);
    row["graph_index_report"]["graph_revision_present"] = serde_json::json!(true);
    row["graph_index_report"]["scope_digest_present"] = serde_json::json!(true);

    accumulate_p7_index_diagnostics(&mut P7DetailAggregate::default(), &row)
        .expect("unused graph metadata is informational, not a used-graph proof");
}

#[test]
fn unused_facet_metadata_is_not_counted_as_used_facet_proof() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["facet_index_report"]["used"] = serde_json::json!(false);
    row["facet_index_report"]["posting_doc_read_count"] = serde_json::json!(0);
    row["facet_index_report"]["owner_doc_read_count"] = serde_json::json!(0);
    row["index_diagnostics"]["facet_index_used_questions"] = serde_json::json!(0);
    row["index_diagnostics"]["facet_posting_doc_read_count"] = serde_json::json!(0);
    row["index_diagnostics"]["facet_owner_doc_read_count"] = serde_json::json!(0);
    row["index_diagnostics"]["facet_manifest_integrity_verified_questions"] = serde_json::json!(0);

    accumulate_p7_index_diagnostics(&mut P7DetailAggregate::default(), &row)
        .expect("unused facet metadata is informational, not a used-facet proof");
}

#[test]
fn facet_zero_hit_requires_lookup_and_exact_manifest_read_proof() {
    let expected = expected_question("q-1", 0);
    let mut clean_zero_hit = detail_row(&expected);
    clean_zero_hit["facet_index_report"]["manifest_matched_posting_count"] = serde_json::json!(0);
    clean_zero_hit["facet_index_report"]["posting_doc_read_count"] = serde_json::json!(0);
    clean_zero_hit["facet_index_report"]["owner_key_lookup_count"] = serde_json::json!(0);
    clean_zero_hit["facet_index_report"]["owner_doc_read_count"] = serde_json::json!(0);
    clean_zero_hit["index_diagnostics"]["facet_manifest_matched_posting_count"] =
        serde_json::json!(0);
    clean_zero_hit["index_diagnostics"]["facet_posting_doc_read_count"] = serde_json::json!(0);
    clean_zero_hit["index_diagnostics"]["facet_owner_key_lookup_count"] = serde_json::json!(0);
    clean_zero_hit["index_diagnostics"]["facet_owner_doc_read_count"] = serde_json::json!(0);
    clean_zero_hit["index_diagnostics"]["facet_clean_zero_hit_questions"] = serde_json::json!(1);
    accumulate_p7_index_diagnostics(&mut P7DetailAggregate::default(), &clean_zero_hit)
        .expect("manifest-verified zero hit remains a used bounded lookup");

    let mut missing_manifest_posting = clean_zero_hit.clone();
    missing_manifest_posting["facet_index_report"]["manifest_matched_posting_count"] =
        serde_json::json!(1);
    assert!(accumulate_p7_index_diagnostics(
        &mut P7DetailAggregate::default(),
        &missing_manifest_posting,
    )
    .is_err());

    let mut no_lookup = clean_zero_hit;
    no_lookup["facet_index_report"]["posting_key_lookup_count"] = serde_json::json!(0);
    assert!(
        accumulate_p7_index_diagnostics(&mut P7DetailAggregate::default(), &no_lookup).is_err()
    );
}

#[test]
fn graph_v2_raw_index_report_requires_every_safe_integrity_fact() {
    let expected = expected_question("q-1", 0);
    for field in [
        "manifest_contract_verified",
        "selected_dependency_chain_verified",
        "full_scope_closure_verified",
        "manifest_generation_present",
        "graph_revision_present",
        "scope_digest_present",
        "maintenance_required",
        "incident_present",
        "read_path_mutation_delta",
    ] {
        let mut row = detail_row(&expected);
        row["graph_index_report"]
            .as_object_mut()
            .expect("graph report")
            .remove(field);
        assert!(
            accumulate_p7_index_diagnostics(&mut P7DetailAggregate::default(), &row).is_err(),
            "missing {field} must fail closed"
        );
    }
}

#[test]
fn graph_v2_raw_index_report_rejects_sensitive_values() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["graph_index_report"]["scope_digest"] = serde_json::json!("not-safe-to-expose");

    assert!(accumulate_p7_index_diagnostics(&mut P7DetailAggregate::default(), &row).is_err());
}

#[test]
fn graph_v2_index_diagnostics_are_additive() {
    let source = W4ExternalNoisyIndexDiagnostics {
        graph_manifest_contract_verified_questions: 1,
        graph_selected_dependency_chain_verified_questions: 2,
        graph_full_scope_closure_verified_questions: 3,
        graph_manifest_generation_present_questions: 4,
        graph_revision_present_questions: 5,
        graph_scope_digest_present_questions: 6,
        graph_maintenance_required_questions: 7,
        graph_incident_questions: 8,
        graph_read_path_mutation_delta: 9,
        ..W4ExternalNoisyIndexDiagnostics::default()
    };
    let mut aggregate = source.clone();

    add_index_diagnostics(&mut aggregate, &source);

    assert_eq!(aggregate.graph_manifest_contract_verified_questions, 2);
    assert_eq!(
        aggregate.graph_selected_dependency_chain_verified_questions,
        4
    );
    assert_eq!(aggregate.graph_full_scope_closure_verified_questions, 6);
    assert_eq!(aggregate.graph_manifest_generation_present_questions, 8);
    assert_eq!(aggregate.graph_revision_present_questions, 10);
    assert_eq!(aggregate.graph_scope_digest_present_questions, 12);
    assert_eq!(aggregate.graph_maintenance_required_questions, 14);
    assert_eq!(aggregate.graph_incident_questions, 16);
    assert_eq!(aggregate.graph_read_path_mutation_delta, 18);
}

#[test]
fn graph_v2_index_diagnostics_reject_legacy_shape() {
    assert!(
        serde_json::from_value::<W4ExternalNoisyIndexDiagnostics>(serde_json::json!({
            "questions_with_index_report": 1,
            "index_used_questions": 1
        }))
        .is_err()
    );
}

#[test]
fn summary_recomputation_rejects_tampered_graph_v2_aggregate() {
    let expected = expected_question("q-1", 0);
    let aggregate = verify_rows(&[detail_row(&expected)], &[expected], "graph-v2-summary")
        .expect("exact graph v2 detail");
    let mut claimed = serde_json::json!({
        "samples": aggregate.samples,
        "questions": aggregate.questions,
        "evidence_questions": aggregate.evidence_questions,
        "any_evidence_hit": aggregate.any_evidence_hit,
        "all_evidence_hit": aggregate.all_evidence_hit,
        "write_errors": aggregate.write_errors,
        "recall_errors": aggregate.recall_errors,
        "stage_hit_counts": aggregate.stage_hit_counts,
        "index_diagnostics": aggregate.index_diagnostics,
        "w4_1_diagnostics": aggregate.w4_1_diagnostics,
        "facet_ablation": aggregate.facet_ablation,
        "p7_loss_ledger": aggregate.p7_loss_ledger,
        "p7_production_delivery": aggregate.p7_production_delivery,
    });
    validate_p7_detail_metrics(&claimed, &aggregate).expect("exact graph v2 aggregate");
    claimed["index_diagnostics"]["graph_selected_dependency_chain_verified_questions"] =
        serde_json::json!(1);

    assert!(validate_p7_detail_metrics(&claimed, &aggregate).is_err());
}

#[test]
fn graph_v2_release_conditions_require_selected_chain_but_not_full_scope() {
    let diagnostics_value = serde_json::json!({
        "questions_with_index_report": 2,
        "index_used_questions": 2,
        "fallback_full_scan_questions": 0,
        "source_candidate_count": 2,
        "matched_source_anchor_count": 2,
        "unmatched_source_anchor_count": 0,
        "indexed_neighbor_count": 2,
        "filtered_node_count": 0,
        "filtered_edge_count": 0,
        "filtered_backlink_count": 0,
        "failure_count": 0,
        "graph_manifest_contract_verified_questions": 2,
        "graph_selected_dependency_chain_verified_questions": 2,
        "graph_full_scope_closure_verified_questions": 0,
        "graph_manifest_generation_present_questions": 2,
        "graph_revision_present_questions": 2,
        "graph_scope_digest_present_questions": 2,
        "graph_maintenance_required_questions": 0,
        "graph_incident_questions": 0,
        "graph_read_path_mutation_delta": 0,
        "facet_questions_with_index_report": 2,
        "facet_index_used_questions": 2,
        "facet_report_only_questions": 0,
        "facet_fallback_full_scan_questions": 0,
        "facet_source_candidate_count": 2,
        "facet_matched_source_candidate_count": 2,
        "facet_posting_key_lookup_count": 2,
        "facet_manifest_matched_posting_count": 2,
        "facet_posting_doc_read_count": 2,
        "facet_owner_key_lookup_count": 2,
        "facet_owner_doc_read_count": 2,
        "facet_zero_posting_key_lookup_questions": 0,
        "facet_clean_zero_hit_questions": 0,
        "facet_manifest_integrity_verified_questions": 2,
        "facet_manifest_integrity_failure_count": 0,
        "facet_exact_match_count": 2,
        "facet_expanded_match_count": 0,
        "facet_failure_count": 0
    });
    let diagnostics =
        serde_json::from_value::<W4ExternalNoisyIndexDiagnostics>(diagnostics_value.clone())
            .expect("graph v2 diagnostics");
    let mut summary = W4ExternalNoisyBenchmarkSummary {
        questions: 2,
        index_diagnostics: Some(diagnostics.clone()),
        ..W4ExternalNoisyBenchmarkSummary::default()
    };

    assert!(index_diagnostics_show_index_effect(&diagnostics));
    assert!(w4_external_index_diagnostics_no_full_scan(&summary));

    for field in [
        "graph_manifest_contract_verified_questions",
        "graph_selected_dependency_chain_verified_questions",
        "graph_manifest_generation_present_questions",
        "graph_revision_present_questions",
        "graph_scope_digest_present_questions",
    ] {
        let mut invalid_value = diagnostics_value.clone();
        invalid_value[field] = serde_json::json!(1);
        let invalid: W4ExternalNoisyIndexDiagnostics =
            serde_json::from_value(invalid_value).expect("invalid graph diagnostics");
        summary.index_diagnostics = Some(invalid.clone());
        assert!(!index_diagnostics_show_index_effect(&invalid));
        assert!(!w4_external_index_diagnostics_no_full_scan(&summary));
    }

    for field in [
        "graph_maintenance_required_questions",
        "graph_incident_questions",
        "graph_read_path_mutation_delta",
    ] {
        let mut invalid_value = diagnostics_value.clone();
        invalid_value[field] = serde_json::json!(1);
        let invalid: W4ExternalNoisyIndexDiagnostics =
            serde_json::from_value(invalid_value).expect("unsafe graph diagnostics");
        summary.index_diagnostics = Some(invalid.clone());
        assert!(!index_diagnostics_show_index_effect(&invalid));
        assert!(!w4_external_index_diagnostics_no_full_scan(&summary));
    }

    let mut oracle_diagnostics = diagnostics;
    oracle_diagnostics.facet_index_used_questions = 1;
    oracle_diagnostics.facet_manifest_integrity_verified_questions = 1;
    let oracle = W4ExternalNoisyBenchmarkSummary {
        suite: "longmemeval_oracle".to_string(),
        questions: 2,
        index_diagnostics: Some(oracle_diagnostics),
        ..W4ExternalNoisyBenchmarkSummary::default()
    };
    assert!(w4_external_index_diagnostics_no_full_scan(&oracle));
}

#[test]
fn detail_recomputation_rejects_tampered_w41_claim() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    accumulate_p7_w41_diagnostics(&mut P7DetailAggregate::default(), &row, &expected)
        .expect("untampered W4.1 detail");
    row["stage_diagnostics"]["first_any_hit_stage"] = serde_json::json!("source");

    assert!(
        accumulate_p7_w41_diagnostics(&mut P7DetailAggregate::default(), &row, &expected).is_err()
    );
}

#[test]
fn detail_recomputation_rejects_mixed_run_id() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["run_id"] = serde_json::json!("other-run");

    assert!(validate_p7_detail_identity(
        &row,
        "test_suite",
        "test-run",
        &expected,
        &mut BTreeSet::new(),
        &mut BTreeSet::new()
    )
    .is_err());
}

#[test]
fn summary_recomputation_rejects_tampered_w41_aggregate() {
    let expected = expected_question("q-1", 0);
    let mut aggregate = P7DetailAggregate {
        samples: 1,
        questions: 1,
        evidence_questions: 1,
        ..P7DetailAggregate::default()
    };
    accumulate_p7_w41_diagnostics(&mut aggregate, &detail_row(&expected), &expected)
        .expect("exact W4.1 detail");
    let mut claimed = serde_json::json!({
        "samples": aggregate.samples,
        "questions": aggregate.questions,
        "evidence_questions": aggregate.evidence_questions,
        "any_evidence_hit": aggregate.any_evidence_hit,
        "all_evidence_hit": aggregate.all_evidence_hit,
        "write_errors": aggregate.write_errors,
        "recall_errors": aggregate.recall_errors,
        "stage_hit_counts": aggregate.stage_hit_counts,
        "index_diagnostics": aggregate.index_diagnostics,
        "w4_1_diagnostics": aggregate.w4_1_diagnostics,
        "facet_ablation": aggregate.facet_ablation,
        "p7_loss_ledger": aggregate.p7_loss_ledger,
        "p7_production_delivery": aggregate.p7_production_delivery,
    });
    validate_p7_detail_metrics(&claimed, &aggregate).expect("exact W4.1 aggregate");
    claimed["w4_1_diagnostics"]["gold_rank_sum"] = serde_json::json!(999);

    assert!(validate_p7_detail_metrics(&claimed, &aggregate).is_err());
}

#[test]
fn sdk_build_fingerprint_uses_length_prefixed_contract_and_file_count() {
    let root = std::env::temp_dir().join(format!("bm-p7-sdk-fingerprint-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("fingerprint root");
    let first = root.join("a");
    let second = root.join("bc");
    fs::write(&first, b"bc").expect("first input");
    fs::write(&second, b"a").expect("second input");

    let fingerprint = p7_fingerprint_files_with_contract(
        &root,
        &[first, second],
        P7_SDK_BUILD_FINGERPRINT_CONTRACT,
    )
    .expect("length-prefixed SDK fingerprint");

    assert_eq!(
        fingerprint,
        "032c6e5efb6729d27492bcca15f7938b6b50a265b6a527d44e6534911c5cbdbd"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn p7_build_fingerprint_input_order_remains_path_component_order() {
    let root = std::env::temp_dir().join(format!("bm-p7-component-order-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("nested")).expect("nested source root");
    fs::write(root.join("nested.rs"), b"module").expect("module source");
    fs::write(root.join("nested/a.rs"), b"nested").expect("nested source");

    let inputs = p7_fingerprint_inputs(&root, &["nested.rs", "nested"])
        .expect("P7 component-ordered inputs");

    assert_eq!(
        inputs
            .iter()
            .map(|path| path.strip_prefix(&root).expect("relative input"))
            .collect::<Vec<_>>(),
        vec![Path::new("nested/a.rs"), Path::new("nested.rs"),]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn compiled_sdk_fingerprint_matches_independent_disk_recomputation() {
    let sdk_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("SDK workspace root");
    let inputs = p7_fingerprint_inputs(sdk_root, &P7_SDK_BUILD_INPUTS).expect("SDK build inputs");
    let disk =
        p7_fingerprint_files_with_contract(sdk_root, &inputs, P7_SDK_BUILD_FINGERPRINT_CONTRACT)
            .expect("SDK disk fingerprint");

    assert_eq!(disk, P7_TRUSTED_SDK_BUILD_FINGERPRINT);
}

#[test]
fn release_source_exclusions_never_hide_domain_source_directories() {
    let root = Path::new("/workspace");
    for relative in [
        "crates/core/src/memory/mod.rs",
        "crates/core/src/skills/mod.rs",
        "crates/eval-certification/src/results/mod.rs",
    ] {
        assert!(
            !p7_release_gate_source_path_is_excluded(root, &root.join(relative), &[], &[])
                .expect("domain source exclusion decision"),
            "domain source must remain release-governed: {relative}"
        );
    }
    assert!(p7_release_gate_source_path_is_excluded(
        root,
        &root.join("target/release/operator"),
        &[],
        &[],
    )
    .expect("build output exclusion decision"));
    for relative in [
        "memory/store.db",
        "results/run.json",
        "crates/sdk/memory/store.db",
    ] {
        assert!(
            p7_release_gate_source_path_is_excluded(
                root,
                &root.join(relative),
                &[],
                &P7_AGENT_MEMORY_RELEASE_GATE_EXCLUDED_DIRECTORIES,
            )
            .expect("owner output exclusion decision"),
            "owner output must remain outside release source: {relative}"
        );
    }
    assert!(!p7_release_gate_source_path_is_excluded(
        root,
        &root.join("skills/beetle-memory-development/SKILL.md"),
        &[],
        &P7_AGENT_MEMORY_RELEASE_GATE_EXCLUDED_DIRECTORIES,
    )
    .expect("tracked skill source exclusion decision"));
}

#[test]
fn compiled_operator_fingerprint_matches_independent_disk_recomputation() {
    let sdk_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("SDK workspace root");
    let inputs = p7_operator_build_inputs(sdk_root).expect("operator build inputs");
    let disk = p7_fingerprint_files_with_contract(
        sdk_root,
        &inputs,
        P7_OPERATOR_BUILD_FINGERPRINT_CONTRACT,
    )
    .expect("operator disk fingerprint");

    assert_eq!(disk, P7_EMBEDDED_OPERATOR_BUILD_FINGERPRINT);
}

#[test]
fn verifier_identity_requires_release_profile_and_bound_manifest_fields() {
    let identity = p7_current_verifier_identity();

    assert!(p7_verifier_identity_is_valid(&identity));
    assert_eq!(identity.build_profile, "release");
    assert!(is_sha256(&identity.operator_executable_sha256));
    assert!(is_sha256(&identity.release_manifest_sha256));
    assert_eq!(
        identity.source_anchor_sha256,
        identity.operator_build_fingerprint
    );
}

fn p7_gate_source_fixture(label: &str) -> (PathBuf, PathBuf, PathBuf) {
    let canonical_temp = fs::canonicalize(std::env::temp_dir()).expect("canonical temp root");
    let root = canonical_temp.join(format!("bm-p7-gate-source-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let sdk_root = root.join("agent-memory");
    let runner_root = root.join("runner");
    fs::create_dir_all(sdk_root.join("crates/core/src")).expect("core source owner");
    fs::create_dir_all(sdk_root.join("crates/sdk/src")).expect("SDK runtime source owner");
    fs::create_dir_all(sdk_root.join("crates/eval-certification/src/bench"))
        .expect("P7 bench submodule owner");
    fs::create_dir_all(sdk_root.join("crates/eval-certification/src/p7_secure_fs"))
        .expect("P7 secure fs submodule owner");
    fs::create_dir_all(sdk_root.join("crates/eval-certification/src/retained_artifact_fs"))
        .expect("retained artifact fs submodule owner");
    fs::create_dir_all(
        sdk_root.join("crates/eval-certification/src/bin/bm-w4-external-noisy-wall"),
    )
    .expect("operator-private frozen owner");
    fs::create_dir_all(sdk_root.join("apps/desktop/src-tauri")).expect("desktop workspace owner");
    fs::create_dir_all(sdk_root.join("dev-docs")).expect("development truth owner");
    fs::create_dir_all(sdk_root.join("dev-docs/archive"))
        .expect("archived development truth owner");
    fs::create_dir_all(sdk_root.join("scripts")).expect("SDK scripts owner");
    fs::create_dir_all(runner_root.join("src")).expect("runner source owner");
    fs::create_dir_all(runner_root.join("tests")).expect("runner tests owner");
    for (path, bytes) in [
        (sdk_root.join("Cargo.toml"), b"sdk-manifest\n".as_slice()),
        (sdk_root.join("Cargo.lock"), b"sdk-lock\n".as_slice()),
        (
            sdk_root.join("crates/core/Cargo.toml"),
            b"core-manifest\n".as_slice(),
        ),
        (
            sdk_root.join("crates/core/src/lib.rs"),
            b"pub fn core() {}\n".as_slice(),
        ),
        (
            sdk_root.join("crates/sdk/Cargo.toml"),
            b"runtime-manifest\n".as_slice(),
        ),
        (
            sdk_root.join("crates/sdk/src/lib.rs"),
            b"pub fn sdk() {}\n".as_slice(),
        ),
        (
            sdk_root.join("crates/eval-certification/Cargo.toml"),
            b"eval-certification-manifest\n".as_slice(),
        ),
        (
            sdk_root.join("crates/eval-certification/build.rs"),
            b"fn main() {}\n".as_slice(),
        ),
        (
            sdk_root.join("crates/eval-certification/src/lib.rs"),
            b"pub fn eval_certification() {}\n".as_slice(),
        ),
        (
            sdk_root.join("crates/eval-certification/src/bench.rs"),
            b"pub fn benchmark() {}\n".as_slice(),
        ),
        (
            sdk_root.join("crates/eval-certification/src/bench/types.rs"),
            b"pub fn benchmark_types() {}\n".as_slice(),
        ),
        (
            sdk_root.join("crates/eval-certification/src/p7_process.rs"),
            b"pub fn process() {}\n".as_slice(),
        ),
        (
            sdk_root.join("crates/eval-certification/src/p7_secure_fs.rs"),
            b"pub fn secure_fs() {}\n".as_slice(),
        ),
        (
            sdk_root.join("crates/eval-certification/src/p7_secure_fs/transactions.rs"),
            b"pub fn secure_fs_transactions() {}\n".as_slice(),
        ),
        (
            sdk_root.join("crates/eval-certification/src/retained_artifact_fs.rs"),
            b"pub fn retained_artifact_fs() {}\n".as_slice(),
        ),
        (
            sdk_root.join("crates/eval-certification/src/retained_artifact_fs/unix.rs"),
            b"pub fn retained_artifact_fs_unix() {}\n".as_slice(),
        ),
        (
            sdk_root.join("crates/eval-certification/src/sealed_execution.rs"),
            b"pub fn sealed_execution() {}\n".as_slice(),
        ),
        (
            sdk_root.join(P7_FROZEN_RUNNER_IDENTITY_RELATIVE_PATH),
            b"frozen-v1\n".as_slice(),
        ),
        (
            sdk_root.join("scripts/check_w4_external_noisy_wall_operator.sh"),
            b"operator-gate-v1\n".as_slice(),
        ),
        (
            sdk_root.join("scripts/check_w4_external_noisy_wall_preflight.sh"),
            b"preflight-gate-v1\n".as_slice(),
        ),
        (
            sdk_root.join("scripts/check_memory_write_transaction_contract.sh"),
            b"transaction-gate-v1\n".as_slice(),
        ),
        (
            sdk_root.join("scripts/check_next_gen_memory_plan.sh"),
            b"next-gen-gate-v1\n".as_slice(),
        ),
        (
            runner_root.join("Cargo.toml"),
            b"runner-manifest\n".as_slice(),
        ),
        (runner_root.join("Cargo.lock"), b"runner-lock\n".as_slice()),
        (runner_root.join("build.rs"), b"fn main() {}\n".as_slice()),
        (
            runner_root.join("src/main.rs"),
            b"fn main() {}\n".as_slice(),
        ),
        (
            runner_root.join("run_full_p7_wall.sh"),
            b"wall-v1\n".as_slice(),
        ),
        (
            runner_root.join("run_p7_max_rss.sh"),
            b"rss-v1\n".as_slice(),
        ),
        (
            runner_root.join("tests/run_full_p7_wall_fake_runner_test.sh"),
            b"wall-test-v1\n".as_slice(),
        ),
        (
            runner_root.join("tests/run_p7_max_rss_fake_runner_test.sh"),
            b"rss-test-v1\n".as_slice(),
        ),
    ] {
        fs::write(path, bytes).expect("gate source fixture");
    }
    for relative in [
        "README.md",
        "governed-memory-facet-index-plan.md",
        "inhabited-subject-projection-refactor-plan.md",
        "long-term-memory-control-surface-plan.md",
        "memory-write-transaction-plan.md",
        "multi-subject-memory-space-plan.md",
        "archive/next-gen-soul-memory-roadmap.md",
        "replay-sandbox-plan.md",
        "runtime-budget-refactor-plan.md",
        "archive/sdk-host-integration-readiness-plan.md",
        "soul-and-subject-memory-boundary.md",
        "temporal-memory-graph-plan.md",
    ] {
        fs::write(sdk_root.join("dev-docs").join(relative), b"truth-v1\n")
            .expect("producer truth fixture");
    }
    (root, sdk_root, runner_root)
}

#[test]
fn broad_gate_manifest_and_producer_semantic_manifest_have_independent_inputs() {
    let (root, sdk_root, runner_root) = p7_gate_source_fixture("exclusions");
    let broad = || {
        p7_release_gate_source_manifest(&sdk_root, &runner_root)
            .expect("broad gate source manifest")
            .source_fingerprint
    };
    let semantic = || {
        p7_producer_semantic_source_manifest(&sdk_root, &runner_root)
            .expect("producer semantic source manifest")
            .source_fingerprint
    };
    let baseline_broad = broad();
    let baseline_semantic = semantic();

    fs::write(
        sdk_root.join(P7_FROZEN_RUNNER_IDENTITY_RELATIVE_PATH),
        b"frozen-v2\n",
    )
    .expect("change frozen release anchor");
    for excluded in [
        sdk_root.join("results/report"),
        runner_root.join("target/noise"),
        runner_root.join("releases/frozen-runner"),
        runner_root.join(".git/index"),
    ] {
        fs::create_dir_all(excluded.parent().expect("excluded parent"))
            .expect("excluded directory");
        fs::write(excluded, b"excluded\n").expect("excluded fixture");
    }
    assert_eq!(
        broad(),
        baseline_broad,
        "frozen/output/VCS artifacts are not release gate inputs"
    );
    assert_eq!(semantic(), baseline_semantic);

    fs::write(
        sdk_root.join("crates/core/src/lib.rs"),
        b"pub fn core_v2() {}\n",
    )
    .expect("change explicit core source");
    assert_ne!(
        broad(),
        baseline_broad,
        "every explicit production source owner must be gate source"
    );
    assert_ne!(
        semantic(),
        baseline_semantic,
        "core source must bind producer semantics"
    );
    fs::write(
        sdk_root.join("crates/core/src/lib.rs"),
        b"pub fn core() {}\n",
    )
    .expect("restore core source");
    fs::create_dir_all(sdk_root.join("dev-docs")).expect("unrelated docs owner");
    fs::write(
        sdk_root.join("dev-docs/governed-memory-facet-index-plan.md"),
        b"p7-truth-v2\n",
    )
    .expect("write producer truth source");
    assert_ne!(
        broad(),
        baseline_broad,
        "broad release identity must bind truth consumed by its gates"
    );
    assert_eq!(
        semantic(),
        baseline_semantic,
        "truth-source review must not expand producer executable semantics"
    );
    fs::write(
        sdk_root.join("dev-docs/governed-memory-facet-index-plan.md"),
        b"truth-v1\n",
    )
    .expect("restore producer truth source");

    fs::write(
        sdk_root.join("crates/eval-certification/src/bench.rs"),
        b"pub fn benchmark_v2() {}\n",
    )
    .expect("change neighboring certification source");
    let replay_source_broad = broad();
    let replay_source_semantic = semantic();
    assert_ne!(
        replay_source_broad, baseline_broad,
        "producer source identity must bind the bm-eval-certification code linked into the runner"
    );
    assert_ne!(replay_source_semantic, baseline_semantic);

    fs::create_dir_all(sdk_root.join("crates/eval-certification/src/docs"))
        .expect("included nested docs owner");
    fs::write(
        sdk_root.join("crates/eval-certification/src/docs/gate-note"),
        b"included\n",
    )
    .expect("included nested docs source");
    let nested_docs_broad = broad();
    let nested_docs_semantic = semantic();
    assert_ne!(nested_docs_broad, replay_source_broad);
    assert_eq!(
        nested_docs_semantic, replay_source_semantic,
        "arbitrary neighboring files must not enter the minimal producer manifest"
    );

    fs::write(
        sdk_root.join("scripts/check_w4_external_noisy_wall_operator.sh"),
        b"operator-gate-v2\n",
    )
    .expect("change SDK gate source");
    let operator_broad = broad();
    let operator_semantic = semantic();
    assert_ne!(operator_broad, nested_docs_broad);
    assert_eq!(
        operator_semantic, nested_docs_semantic,
        "producer semantics must not bind verifier orchestration"
    );
    fs::write(
        sdk_root.join("scripts/check_next_gen_memory_plan.sh"),
        b"next-gen-gate-v2\n",
    )
    .expect("change producer contract gate source");
    let contract_broad = broad();
    let contract_semantic = semantic();
    assert_ne!(contract_broad, operator_broad);
    assert_eq!(contract_semantic, operator_semantic);
    fs::write(
        runner_root.join("tests/run_full_p7_wall_fake_runner_test.sh"),
        b"wall-test-v2\n",
    )
    .expect("change runner test source");
    assert_ne!(
        broad(),
        contract_broad,
        "broad gate manifest must bind the test it executes"
    );
    assert_eq!(semantic(), contract_semantic);

    let _ = fs::remove_dir_all(root);
}

#[test]
fn p7_source_identities_bind_generation_neutral_execution_owners() {
    let (root, sdk_root, runner_root) = p7_gate_source_fixture("neutral-owners");
    let fingerprints = || {
        (
            p7_release_gate_source_manifest(&sdk_root, &runner_root)
                .expect("broad gate source manifest")
                .source_fingerprint,
            p7_producer_semantic_source_manifest(&sdk_root, &runner_root)
                .expect("producer semantic source manifest")
                .source_fingerprint,
        )
    };
    let baseline = fingerprints();

    for (relative, replacement) in [
        (
            "crates/eval-certification/src/retained_artifact_fs.rs",
            b"pub fn retained_artifact_fs_v2() {}\n".as_slice(),
        ),
        (
            "crates/eval-certification/src/retained_artifact_fs/unix.rs",
            b"pub fn retained_artifact_fs_unix_v2() {}\n".as_slice(),
        ),
        (
            "crates/eval-certification/src/p7_secure_fs/transactions.rs",
            b"pub fn secure_fs_transactions_v2() {}\n".as_slice(),
        ),
        (
            "crates/eval-certification/src/bench/types.rs",
            b"pub fn benchmark_types_v2() {}\n".as_slice(),
        ),
        (
            "crates/eval-certification/src/sealed_execution.rs",
            b"pub fn sealed_execution_v2() {}\n".as_slice(),
        ),
    ] {
        let path = sdk_root.join(relative);
        let original = fs::read(&path).expect("read neutral owner fixture");
        fs::write(&path, replacement).expect("mutate neutral owner fixture");
        let mutated = fingerprints();
        assert_ne!(
            mutated.0, baseline.0,
            "{relative} must change the broad release source identity"
        );
        assert_ne!(
            mutated.1, baseline.1,
            "{relative} must change the producer semantic source identity"
        );
        fs::write(path, original).expect("restore neutral owner fixture");
        assert_eq!(fingerprints(), baseline);
    }

    let _ = fs::remove_dir_all(root);
}

#[test]
fn replay_library_does_not_compile_the_frozen_runner_anchor() {
    let replay_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let library = fs::read_to_string(replay_root.join("src/lib.rs"))
        .expect("read bm-eval-certification library owner");

    assert!(
        !library.contains("mod p7_frozen_runner_identity"),
        "the shared bm-eval-certification library must be stateless so the measured runner cannot embed its own frozen SHA"
    );
}

#[test]
fn legacy_merged_provenance_without_admission_is_rejected() {
    let legacy = serde_json::json!({
        "run_id": "run-1",
        "contract_version": P7_CONTRACT_VERSION,
        "sdk_report_schema_version": MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
        "sdk_build_fingerprint": "1".repeat(64),
        "runner_build_fingerprint": "2".repeat(64),
        "runner_lock_fingerprint": "3".repeat(64),
        "executable_sha256": "4".repeat(64),
        "gate_attestation_sha256": "5".repeat(64),
        "gate_source_fingerprint": "6".repeat(64),
        "gate_ids": P7_REQUIRED_RELEASE_GATE_IDS,
        "build_profile": "release",
        "input_sha256": "7".repeat(64),
        "merged_detail_sha256": "8".repeat(64),
        "ordered_shard_digest_manifest": []
    });

    assert!(
        serde_json::from_value::<P7MergedProvenance>(legacy).is_err(),
        "old merged provenance without an immutable cohort admission must fail closed"
    );
}

#[cfg(unix)]
#[test]
fn release_gate_source_fingerprint_rejects_symlinks_that_escape_the_owner() {
    use std::os::unix::fs::symlink;

    let (root, sdk_root, runner_root) = p7_gate_source_fixture("symlink");
    let outside = root.join("outside.sh");
    fs::write(&outside, b"outside\n").expect("outside source");
    symlink(&outside, sdk_root.join("crates/core/src/symlink.rs")).expect("source symlink");

    assert!(p7_release_gate_source_fingerprint(&sdk_root, &runner_root).is_err());

    let _ = fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn release_gate_source_manifest_binds_an_internal_symlink_and_its_target() {
    use std::os::unix::fs::symlink;

    let (root, sdk_root, runner_root) = p7_gate_source_fixture("internal-symlink");
    let target = sdk_root.join("crates/core/src/tool_real.rs");
    let link = sdk_root.join("crates/core/src/tool_link.rs");
    fs::write(&target, b"tool-v1\n").expect("internal symlink target");
    symlink("tool_real.rs", &link).expect("internal source symlink");

    let (manifest, receipt) = p7_release_gate_source_manifest_with_receipt(&sdk_root, &runner_root)
        .expect("internal symlink manifest");
    let regular_entries = manifest
        .entries
        .iter()
        .filter(|entry| entry.entry_kind == P7ReleaseSourceManifestEntryKind::RegularFile)
        .collect::<Vec<_>>();
    assert_eq!(receipt.unique_artifact_count, regular_entries.len() as u64);
    assert_eq!(receipt.full_read_pass_count, receipt.unique_artifact_count);
    assert_eq!(
        receipt.artifact_bytes_read,
        regular_entries
            .iter()
            .map(|entry| entry.byte_len)
            .sum::<u64>()
    );
    assert_eq!(receipt.admitted_artifact_bytes, receipt.artifact_bytes_read);
    assert_eq!(receipt.duplicate_artifact_count, 0);
    assert!(receipt.passed);
    assert!(manifest.entries.iter().any(|entry| {
        entry.owner == "agent-memory"
            && entry.relative_path == "crates/core/src/tool_link.rs"
            && entry.entry_kind == P7ReleaseSourceManifestEntryKind::SymbolicLink
    }));
    let baseline = manifest.source_fingerprint;

    fs::write(&target, b"tool-v2\n").expect("change internal symlink target");
    assert_ne!(
        p7_release_gate_source_fingerprint(&sdk_root, &runner_root)
            .expect("changed internal symlink target fingerprint"),
        baseline,
        "the manifest must bind the content consumed through an internal symlink"
    );

    let _ = fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn release_gate_source_manifest_rejects_a_symlink_into_an_excluded_directory() {
    use std::os::unix::fs::symlink;

    let (root, sdk_root, runner_root) = p7_gate_source_fixture("excluded-symlink-target");
    fs::create_dir_all(sdk_root.join("target")).expect("excluded target directory");
    fs::write(sdk_root.join("target/tool.sh"), b"unattested\n").expect("excluded symlink target");
    symlink(
        "../../../target/tool.sh",
        sdk_root.join("crates/core/src/tool_link.rs"),
    )
    .expect("symlink into excluded source");

    assert!(
        p7_release_gate_source_manifest(&sdk_root, &runner_root).is_err(),
        "an included gate input must not reach content omitted from the source manifest"
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn maximum_rss_evidence_rejects_legacy_schema_without_measurement_contract() {
    let legacy = serde_json::json!({
        "schema_version": "p7_maximum_rss_evidence_v1",
        "completed": true,
        "rss_gate_passed": true,
        "run_id": "rss-run",
        "suite": P7_MAXIMUM_RSS_SUITE,
        "dataset_file": "longmemeval_m_cleaned.json",
        "dataset_sha256": "1".repeat(64),
        "input_bytes": 1,
        "dataset_index": 0,
        "question_index": 0,
        "question_id": "q0",
        "question_sha256": "2".repeat(64),
        "maximum_rss_bytes": 1,
        "rss_limit_bytes": P7_MAXIMUM_RSS_LIMIT_BYTES,
        "preflight_report_sha256": "3".repeat(64),
        "runner_stdout_sha256": "4".repeat(64),
        "legacy_counter_sha256": "5".repeat(64),
        "detail_sha256": "6".repeat(64),
        "summary_sha256": "7".repeat(64),
        "preflight_validated_after_measurement": true,
        "preflight": {
            "run_id": "rss-run",
            "sdk_build_fingerprint": "8".repeat(64),
            "runner_build_fingerprint": "b".repeat(64),
            "runner_lock_fingerprint": "c".repeat(64),
            "executable_sha256": "d".repeat(64),
            "executable_canonical_path": "/tmp/runner",
            "build_profile": "release"
        }
    });

    assert!(serde_json::from_value::<P7MaximumRssEvidence>(legacy).is_err());
}

#[test]
fn maximum_rss_measurement_contract_rejects_failed_child_and_receipt_drift() {
    let benchmark_root = Path::new("/tmp/p7-rss-contract");
    let preflight = P7RunnerPreflightReport {
        schema_version: P7_RUNNER_PREFLIGHT_SCHEMA_VERSION.to_string(),
        run_id: "rss-run".to_string(),
        sdk_build_fingerprint: "a".repeat(64),
        runner_build_fingerprint: "d".repeat(64),
        runner_lock_fingerprint: "e".repeat(64),
        executable_sha256: "f".repeat(64),
        executable_canonical_path: "/tmp/runner".to_string(),
        gate_attestation_sha256: "1".repeat(64),
        release_metadata_sha256: "2".repeat(64),
        gate_source_fingerprint: "3".repeat(64),
        gate_source_manifest_sha256: "4".repeat(64),
        gate_ids: P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec(),
        build_profile: "release".to_string(),
    };
    let mut measurement = P7MaximumRssMeasurementReport {
        schema_version: P7_MAXIMUM_RSS_MEASUREMENT_SCHEMA_VERSION.to_string(),
        run_id: "rss-run".to_string(),
        child_exit_status: 0,
        child_executable_canonical_path: preflight.executable_canonical_path.clone(),
        child_executable_sha256: preflight.executable_sha256.clone(),
        child_args: p7_expected_maximum_rss_child_args(benchmark_root, "rss-run"),
        maximum_rss_bytes: 1024,
        supervisor_receipt: crate::p7_process::P7ProcessReceipt {
            schema_version: "p7_sealed_process_receipt_v1".to_string(),
            sealed_executable_sha256: Some(preflight.executable_sha256.clone()),
            pid: 42,
            process_group: 42,
            maximum_rss_bytes: 1024,
            elapsed_millis: 1_000,
        },
        runner_stdout: P7MeasuredArtifactIdentity {
            device: 1,
            inode: 2,
            byte_len: 3,
            sha256: "4".repeat(64),
        },
        runner_stderr: P7MeasuredArtifactIdentity {
            device: 1,
            inode: 3,
            byte_len: 4,
            sha256: "5".repeat(64),
        },
    };

    validate_p7_maximum_rss_measurement_contract(
        &measurement,
        benchmark_root,
        "rss-run",
        &preflight,
    )
    .expect("exact successful measurement contract");

    measurement.child_exit_status = 9;
    assert!(validate_p7_maximum_rss_measurement_contract(
        &measurement,
        benchmark_root,
        "rss-run",
        &preflight,
    )
    .is_err());
    measurement.child_exit_status = 0;
    measurement.supervisor_receipt.sealed_executable_sha256 = Some("2".repeat(64));
    assert!(validate_p7_maximum_rss_measurement_contract(
        &measurement,
        benchmark_root,
        "rss-run",
        &preflight,
    )
    .is_err());
    measurement.supervisor_receipt.sealed_executable_sha256 =
        Some(preflight.executable_sha256.clone());
    measurement.child_executable_sha256 = "3".repeat(64);
    assert!(validate_p7_maximum_rss_measurement_contract(
        &measurement,
        benchmark_root,
        "rss-run",
        &preflight,
    )
    .is_err());
    measurement.child_executable_sha256 = preflight.executable_sha256.clone();
    measurement.child_args.pop();
    assert!(validate_p7_maximum_rss_measurement_contract(
        &measurement,
        benchmark_root,
        "rss-run",
        &preflight,
    )
    .is_err());
}

#[test]
fn artifact_snapshot_rejects_same_bytes_file_identity_replacement() {
    let temp_root = fs::canonicalize(std::env::temp_dir()).expect("canonical temp root");
    let root = temp_root.join(format!("bm-p7-artifact-snapshot-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("artifact root");
    let path = root.join("artifact.json");
    fs::write(&path, b"stable\n").expect("initial artifact");
    let snapshot =
        P7RegularArtifactSnapshot::capture(&path, &root, &root).expect("initial regular snapshot");
    let replacement = root.join("replacement.json");
    fs::write(&replacement, b"stable\n").expect("same-byte replacement");
    fs::rename(&replacement, &path).expect("replace artifact inode");

    assert!(snapshot.verify_unchanged().is_err());

    let digest_snapshot =
        P7RegularArtifactSnapshot::capture(&path, &root, &root).expect("replacement snapshot");
    fs::write(&path, b"changed\n").expect("change artifact bytes");
    assert!(digest_snapshot.verify_unchanged().is_err());

    let outside = temp_root.join(format!("bm-p7-artifact-outside-{}", std::process::id()));
    fs::write(&outside, b"outside\n").expect("outside artifact");
    assert!(P7RegularArtifactSnapshot::capture(&outside, &temp_root, &root).is_err());

    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_file(outside);
}

#[cfg(unix)]
#[test]
fn regular_file_contract_rejects_a_file_beneath_a_symlinked_parent() {
    use std::os::unix::fs::symlink;

    let root = std::env::temp_dir().join(format!("bm-p7-parent-symlink-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let real = root.join("real");
    let alias = root.join("alias");
    fs::create_dir_all(&real).expect("real parent");
    fs::write(real.join("artifact.json"), b"{}\n").expect("artifact");
    symlink(&real, &alias).expect("parent symlink");

    assert!(p7_require_regular_file(&alias.join("artifact.json")).is_err());

    let _ = fs::remove_dir_all(root);
}

#[test]
fn maximum_rss_summary_binds_trusted_dataset_and_frozen_preflight() {
    let root = Path::new("/tmp/p7-rss-contract");
    let input_path = root.join("data/longmemeval_m_cleaned.json");
    let detail_path = root.join(
        "results/runs/rss-run/longmemeval_m_cleaned.shard-0-of-1.limit-1.question-index-0.jsonl",
    );
    let summary_path = root.join(
        "results/runs/rss-run/longmemeval_m_cleaned.shard-0-of-1.limit-1.question-index-0.summary.json",
    );
    let dataset = p7_trusted_dataset(P7_MAXIMUM_RSS_SUITE).expect("trusted m_cleaned");
    let preflight = P7RunnerPreflightReport {
        schema_version: P7_RUNNER_PREFLIGHT_SCHEMA_VERSION.to_string(),
        run_id: "rss-run".to_string(),
        sdk_build_fingerprint: "a".repeat(64),
        runner_build_fingerprint: "d".repeat(64),
        runner_lock_fingerprint: "e".repeat(64),
        executable_sha256: "f".repeat(64),
        executable_canonical_path: "/tmp/runner".to_string(),
        gate_attestation_sha256: "1".repeat(64),
        release_metadata_sha256: "2".repeat(64),
        gate_source_fingerprint: "3".repeat(64),
        gate_source_manifest_sha256: "4".repeat(64),
        gate_ids: P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec(),
        build_profile: "release".to_string(),
    };
    let detail_sha256 = "1".repeat(64);
    let mut summary = serde_json::json!({
        "run_id": "rss-run",
        "suite": P7_MAXIMUM_RSS_SUITE,
        "shard_index": 0,
        "shard_total": 1,
        "samples": 1,
        "questions": 1,
        "write_errors": 0,
        "recall_errors": 0,
        "limit": 1,
        "question_limit": null,
        "question_index": 0,
        "completed": true,
        "elapsed_secs": 1.0,
        "input_file": input_path.to_string_lossy(),
        "input_bytes": 123,
        "input_sha256": dataset.input_sha256,
        "detail_file": detail_path.to_string_lossy(),
        "summary_file": summary_path.to_string_lossy(),
        "producer": {
            "schema_version": P7_SHARD_PRODUCER_PROVENANCE_SCHEMA_VERSION,
            "execution_kind": "maximum_rss_diagnostic",
            "run_id": "rss-run",
            "contract_version": P7_CONTRACT_VERSION,
            "sdk_report_schema_version": MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
            "sdk_build_fingerprint": preflight.sdk_build_fingerprint,
            "runner_build_fingerprint": preflight.runner_build_fingerprint,
            "runner_lock_fingerprint": preflight.runner_lock_fingerprint,
            "executable_sha256": preflight.executable_sha256,
            "gate_attestation_sha256": preflight.gate_attestation_sha256,
            "release_metadata_sha256": preflight.release_metadata_sha256,
            "gate_source_fingerprint": preflight.gate_source_fingerprint,
            "gate_source_manifest_sha256": preflight.gate_source_manifest_sha256,
            "gate_ids": preflight.gate_ids,
            "cohort_admission_sha256": "",
            "build_profile": "release",
            "input_sha256": dataset.input_sha256,
            "detail_schema_version": P7_DETAIL_SCHEMA_VERSION,
            "detail_sha256": detail_sha256,
        }
    });
    let producer = serde_json::from_value::<P7ShardProducerProvenance>(summary["producer"].take())
        .expect("typed RSS producer fixture");
    summary["producer"] = serde_json::to_value(
        P7RecordedProducerIdentity::record(&producer).expect("record RSS producer fixture"),
    )
    .expect("serialize recorded RSS producer fixture");

    validate_p7_maximum_rss_summary_contract(
        &summary,
        "rss-run",
        dataset,
        &input_path,
        123,
        &detail_path,
        &summary_path,
        &detail_sha256,
        &preflight,
    )
    .expect("fully bound RSS summary");

    summary["input_sha256"] = serde_json::json!("9".repeat(64));
    assert!(validate_p7_maximum_rss_summary_contract(
        &summary,
        "rss-run",
        dataset,
        &input_path,
        123,
        &detail_path,
        &summary_path,
        &detail_sha256,
        &preflight,
    )
    .is_err());
    summary["input_sha256"] = serde_json::json!(dataset.input_sha256);
    summary["producer"]["executable_sha256"] = serde_json::json!("8".repeat(64));
    assert!(validate_p7_maximum_rss_summary_contract(
        &summary,
        "rss-run",
        dataset,
        &input_path,
        123,
        &detail_path,
        &summary_path,
        &detail_sha256,
        &preflight,
    )
    .is_err());
}

#[test]
fn wall_release_report_requires_preflight_and_maximum_rss_evidence() {
    let report = evaluate_w4_external_noisy_wall(&[]);

    assert!(!report.release_gate_passed);
    assert!(report
        .blocked_reasons
        .contains(&"p7_runner_preflight_missing".to_string()));
    assert!(report
        .blocked_reasons
        .contains(&"p7_maximum_rss_evidence_missing".to_string()));
}

#[test]
fn release_finalizer_cannot_promote_a_failed_benchmark_gate() {
    let run_id = "rss-run";
    let preflight = P7RunnerPreflightReport {
        schema_version: P7_RUNNER_PREFLIGHT_SCHEMA_VERSION.to_string(),
        run_id: run_id.to_string(),
        sdk_build_fingerprint: "a".repeat(64),
        runner_build_fingerprint: "d".repeat(64),
        runner_lock_fingerprint: "e".repeat(64),
        executable_sha256: "f".repeat(64),
        executable_canonical_path: "/tmp/runner".to_string(),
        gate_attestation_sha256: "1".repeat(64),
        release_metadata_sha256: "2".repeat(64),
        gate_source_fingerprint: "3".repeat(64),
        gate_source_manifest_sha256: "4".repeat(64),
        gate_ids: P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec(),
        build_profile: "release".to_string(),
    };
    let dataset = p7_trusted_dataset(P7_MAXIMUM_RSS_SUITE).expect("trusted m_cleaned");
    let maximum_rss = P7MaximumRssEvidence {
        schema_version: P7_MAXIMUM_RSS_EVIDENCE_SCHEMA_VERSION.to_string(),
        completed: true,
        rss_gate_passed: true,
        run_id: run_id.to_string(),
        suite: P7_MAXIMUM_RSS_SUITE.to_string(),
        dataset_file: dataset.file_name.to_string(),
        dataset_sha256: dataset.input_sha256.to_string(),
        input_bytes: 1,
        dataset_index: P7_MAXIMUM_RSS_DATASET_INDEX,
        question_index: P7_MAXIMUM_RSS_QUESTION_INDEX,
        question_id: "q0".to_string(),
        question_sha256: "1".repeat(64),
        maximum_rss_bytes: 1,
        rss_limit_bytes: P7_MAXIMUM_RSS_LIMIT_BYTES,
        measurement_report_sha256: "7".repeat(64),
        measurement_child_exit_status: 0,
        measurement_elapsed_millis: 1_000,
        supervisor_receipt: crate::p7_process::P7ProcessReceipt {
            schema_version: "p7_sealed_process_receipt_v1".to_string(),
            sealed_executable_sha256: Some(preflight.executable_sha256.clone()),
            pid: 42,
            process_group: 42,
            maximum_rss_bytes: 1,
            elapsed_millis: 1_000,
        },
        measured_executable_canonical_path: preflight.executable_canonical_path.clone(),
        measured_executable_sha256: preflight.executable_sha256.clone(),
        preflight_report_sha256: "2".repeat(64),
        runner_stdout_sha256: "3".repeat(64),
        runner_stderr_sha256: "4".repeat(64),
        detail_sha256: "5".repeat(64),
        summary_sha256: "6".repeat(64),
        preflight_validated_after_measurement: true,
        preflight: preflight.clone(),
    };
    let report = W4ExternalNoisyWallReport {
        benchmark_gate_passed: false,
        run_id: Some(run_id.to_string()),
        blocked_reasons: vec![
            "p7_runner_preflight_missing".to_string(),
            "p7_maximum_rss_evidence_missing".to_string(),
        ],
        ..W4ExternalNoisyWallReport::default()
    };

    let finalized =
        finalize_w4_external_noisy_release_report(report, preflight.clone(), maximum_rss.clone())
            .expect("evidence binds to the cohort");

    assert!(!finalized.release_gate_passed);
    assert!(finalized
        .blocked_reasons
        .contains(&"p7_benchmark_gate_failed".to_string()));

    let mut over_limit = P7MaximumRssEvidence {
        rss_gate_passed: false,
        maximum_rss_bytes: P7_MAXIMUM_RSS_LIMIT_BYTES + 1,
        ..maximum_rss
    };
    over_limit.supervisor_receipt.maximum_rss_bytes = over_limit.maximum_rss_bytes;
    let benchmark_passed = W4ExternalNoisyWallReport {
        benchmark_gate_passed: true,
        run_id: Some(run_id.to_string()),
        blocked_reasons: vec![
            "p7_runner_preflight_missing".to_string(),
            "p7_maximum_rss_evidence_missing".to_string(),
        ],
        ..W4ExternalNoisyWallReport::default()
    };
    let over_limit_report =
        finalize_w4_external_noisy_release_report(benchmark_passed, preflight, over_limit)
            .expect("over-limit evidence remains a valid diagnostic report");
    assert!(!over_limit_report.release_gate_passed);
    assert!(over_limit_report.p7_maximum_rss_attached);
    assert!(!over_limit_report.p7_maximum_rss_within_limit);
    assert!(over_limit_report
        .blocked_reasons
        .contains(&"p7_maximum_rss_limit_exceeded".to_string()));
}

#[test]
fn merged_summary_path_is_bound_to_results_runs_cohort() {
    let root = std::env::temp_dir().join(format!("bm-p7-run-path-{}", std::process::id()));
    let valid = root
        .join("results/runs/run-a")
        .join("locomo.merged.summary.json");
    assert_eq!(
        p7_benchmark_root_for_run(&valid, "run-a").expect("valid run path"),
        root
    );
    assert!(p7_benchmark_root_for_run(&valid, "run-b").is_err());
    assert!(
        p7_benchmark_root_for_run(&root.join("results/locomo.merged.summary.json"), "run-a")
            .is_err()
    );
    assert!(p7_benchmark_root_for_run(&valid, "../run-a").is_err());
}

#[test]
fn delivery_integrity_failures_and_drop_reasons_are_kept_separate() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["final_projection_delivery_report"]["integrity_failures"] =
        serde_json::json!(["projection_capsule_mismatch"]);
    row["final_projection_delivery_report"]["delivery_drop_reasons"] =
        serde_json::json!(["render_budget_exhausted"]);

    let aggregate = verify_rows(&[row], &[expected], "delivery-reasons")
        .expect("typed delivery reasons should verify");

    assert_eq!(
        aggregate
            .p7_production_delivery
            .blocked_reason_counts
            .get("projection_capsule_mismatch"),
        Some(&1)
    );
    assert_eq!(
        aggregate
            .p7_production_delivery
            .delivery_drop_reason_counts
            .get("render_budget_exhausted"),
        Some(&1)
    );
}

#[test]
fn detail_recomputation_rejects_forged_final_projection_integrity() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    row["final_projection_integrity"]["raw_private_violation_count"] = serde_json::json!(1);

    assert!(verify_rows(&[row], &[expected], "projection-integrity-forgery").is_err());
}

#[test]
fn detail_recomputation_independently_validates_sdk_projection_delivery_manifest() {
    let expected = expected_question("q-1", 0);

    let mut mismatched_prompt_set = detail_row(&expected);
    mismatched_prompt_set["sdk_projection_delivery_manifest"]["prompt_visible_entries"][1]
        ["content_sha256"] = serde_json::json!("4".repeat(64));
    assert!(verify_rows(
        &[mismatched_prompt_set],
        std::slice::from_ref(&expected),
        "projection-token-set-mismatch"
    )
    .is_err());

    let mut duplicate_capsule = detail_row(&expected);
    let first_capsule_entry =
        duplicate_capsule["sdk_projection_delivery_manifest"]["capsule_entries"][0].clone();
    duplicate_capsule["sdk_projection_delivery_manifest"]["capsule_entries"][1] =
        first_capsule_entry;
    assert!(verify_rows(
        &[duplicate_capsule],
        std::slice::from_ref(&expected),
        "projection-token-duplicate"
    )
    .is_err());

    let mut missing_owner_token = detail_row(&expected);
    missing_owner_token["sdk_projection_delivery_manifest"]["capsule_entries"][0]
        .as_object_mut()
        .expect("SDK capsule digest entry")
        .remove("owner_identity_token");
    assert!(verify_rows(
        &[missing_owner_token],
        std::slice::from_ref(&expected),
        "projection-sdk-manifest-missing-owner-token"
    )
    .is_err());

    let mut raw_owner_ref = detail_row(&expected);
    raw_owner_ref["sdk_projection_delivery_manifest"]["capsule_entries"][0]["owner_ref"] =
        serde_json::json!({"owner_plane": "long_term", "owner_id": "private-owner-id"});
    assert!(verify_rows(
        &[raw_owner_ref],
        std::slice::from_ref(&expected),
        "projection-sdk-manifest-raw-owner-ref"
    )
    .is_err());

    let mut mismatched_final_delivery = detail_row(&expected);
    mismatched_final_delivery["sdk_projection_delivery_manifest"]["capsule_entries"][1]
        ["candidate_id"] = serde_json::json!("candidate-3");
    assert!(verify_rows(
        &[mismatched_final_delivery],
        std::slice::from_ref(&expected),
        "projection-final-delivery-mismatch"
    )
    .is_err());

    let mut forged_render_receipt = detail_row(&expected);
    forged_render_receipt["sdk_projection_delivery_manifest"]["exact_render_match"] =
        serde_json::json!(false);
    assert!(verify_rows(
        &[forged_render_receipt],
        std::slice::from_ref(&expected),
        "projection-render-receipt-forgery"
    )
    .is_err());

    let mut duplicate_receipt = detail_row(&expected);
    let first_receipt =
        duplicate_receipt["sdk_projection_delivery_manifest"]["candidate_receipts"][0].clone();
    duplicate_receipt["sdk_projection_delivery_manifest"]["candidate_receipts"][1] = first_receipt;
    assert!(verify_rows(
        &[duplicate_receipt],
        std::slice::from_ref(&expected),
        "projection-render-receipt-duplicate"
    )
    .is_err());

    let mut forged_runner_bool = detail_row(&expected);
    forged_runner_bool["projection_delivery_proven"] = serde_json::json!(false);
    assert!(verify_rows(
        &[forged_runner_bool],
        &[expected],
        "projection-runner-bool-forgery"
    )
    .is_err());
}

#[test]
fn detail_recomputation_rejects_self_consistent_sdk_manifest_without_runner_content_proof() {
    let expected = expected_question("q-1", 0);
    let mut row = detail_row(&expected);
    for field in [
        "capsule_entries",
        "governed_block_entries",
        "prompt_visible_entries",
    ] {
        row["sdk_projection_delivery_manifest"][field][0]["content_sha256"] =
            serde_json::json!("7".repeat(64));
        row["sdk_projection_delivery_manifest"][field][1]["content_sha256"] =
            serde_json::json!("8".repeat(64));
    }
    row["sdk_projection_delivery_manifest"]["candidate_receipts"][0]["source_block_sha256"] =
        serde_json::json!("9".repeat(64));
    row["sdk_projection_delivery_manifest"]["candidate_receipts"][1]["source_block_sha256"] =
        serde_json::json!("a".repeat(64));
    row["sdk_projection_delivery_manifest"]["system_memory_block_sha256"] =
        serde_json::json!("b".repeat(64));
    row["sdk_projection_delivery_manifest"]["deterministic_envelope_sha256"] =
        serde_json::json!("c".repeat(64));

    assert!(verify_rows(
        &[row],
        std::slice::from_ref(&expected),
        "projection-self-consistent-sdk-manifest-forgery"
    )
    .is_err());

    let mut missing_observation = detail_row(&expected);
    missing_observation
        .as_object_mut()
        .expect("detail row")
        .remove("runner_projection_digest_observation");
    assert!(verify_rows(
        &[missing_observation],
        std::slice::from_ref(&expected),
        "projection-runner-observation-missing"
    )
    .is_err());

    let mut legacy_observation = detail_row(&expected);
    legacy_observation["runner_projection_digest_observation"]["schema_version"] =
        serde_json::json!("p7_runner_projection_digest_observation_v1");
    assert!(verify_rows(
        &[legacy_observation],
        std::slice::from_ref(&expected),
        "projection-runner-observation-legacy-schema"
    )
    .is_err());

    let mut missing_owner_token = detail_row(&expected);
    missing_owner_token["runner_projection_digest_observation"]["capsule_entries"][0]
        .as_object_mut()
        .expect("runner capsule digest entry")
        .remove("owner_identity_token");
    assert!(verify_rows(
        &[missing_owner_token],
        std::slice::from_ref(&expected),
        "projection-runner-observation-missing-owner-token"
    )
    .is_err());

    let mut raw_observation = detail_row(&expected);
    raw_observation["runner_projection_digest_observation"]["raw_content"] =
        serde_json::json!("private capsule content");
    assert!(verify_rows(
        &[raw_observation],
        &[expected],
        "projection-runner-observation-raw-content"
    )
    .is_err());
}

#[test]
fn detail_recomputation_rejects_projection_owner_ref_mismatch() {
    let manifest = projection_delivery_manifest();
    let observation = projection_delivery_observation();

    validate_p7_runner_projection_digest_observation(&observation, &manifest)
        .expect("matching independently observed owner identity tokens must verify");

    for field in [
        "capsule_entries",
        "governed_block_entries",
        "prompt_visible_entries",
        "candidate_receipts",
    ] {
        let mut drifted = observation.clone();
        drifted[field][0]["owner_identity_token"] =
            serde_json::json!(projection_owner_identity_token('9'));
        assert!(validate_p7_runner_projection_digest_observation(&drifted, &manifest).is_err());
    }
}

#[test]
fn detail_recomputation_rejects_forged_or_duplicate_surface_integrity() {
    let expected = expected_question("q-1", 0);
    let mut forged_arithmetic = detail_row(&expected);
    forged_arithmetic["final_projection_integrity"]["surface_reports"][0]
        ["protected_exact_echo_count"] = serde_json::json!(1);
    assert!(verify_rows(
        &[forged_arithmetic],
        std::slice::from_ref(&expected),
        "surface-arithmetic-forgery"
    )
    .is_err());

    let mut duplicate_surface = detail_row(&expected);
    duplicate_surface["final_projection_integrity"]["surface_reports"][1]["surface"] =
        serde_json::json!("prompt");
    assert!(verify_rows(
        &[duplicate_surface],
        &[expected],
        "duplicate-integrity-surface"
    )
    .is_err());
}

#[test]
fn detail_recomputation_rejects_forged_summary_counter() {
    let expected = expected_question("q-1", 0);
    let aggregate = verify_rows(&[detail_row(&expected)], &[expected], "summary")
        .expect("exact detail should verify");
    let mut claimed = serde_json::json!({
        "samples": 1,
        "questions": 1,
        "evidence_questions": 1,
        "any_evidence_hit": 2,
        "all_evidence_hit": 1,
        "write_errors": 0,
        "recall_errors": 0,
        "stage_hit_counts": aggregate.stage_hit_counts,
        "w4_1_diagnostics": aggregate.w4_1_diagnostics,
        "facet_ablation": aggregate.facet_ablation,
        "p7_loss_ledger": aggregate.p7_loss_ledger,
        "p7_production_delivery": aggregate.p7_production_delivery,
        "index_diagnostics": aggregate.index_diagnostics,
    });

    assert!(validate_p7_detail_metrics(&claimed, &aggregate).is_err());
    claimed["any_evidence_hit"] = serde_json::json!(1);
    assert!(validate_p7_detail_metrics(&claimed, &aggregate).is_ok());
}

#[test]
fn production_gate_requires_projection_proof_for_every_question() {
    let mut summary = W4ExternalNoisyBenchmarkSummary {
        questions: 2,
        p7_production_delivery: Some(W4ExternalNoisyP7ProductionDeliveryDiagnostics {
            questions_with_delivery_report: 2,
            eval_selected_matches_delivery_questions: 2,
            eval_rendered_matches_delivery_questions: 2,
            projection_selected_sources_proven_questions: 2,
            projection_delivery_proof_questions: 1,
            final_projection_integrity_questions: 2,
            final_projection_integrity_passed_questions: 2,
            schema_version_counts: [(MEMORY_RECALL_DELIVERY_SCHEMA_VERSION.to_string(), 2)]
                .into_iter()
                .collect(),
            ..W4ExternalNoisyP7ProductionDeliveryDiagnostics::default()
        }),
        ..W4ExternalNoisyBenchmarkSummary::default()
    };

    assert!(!p7_production_delivery_covers_summary(&summary));
    summary
        .p7_production_delivery
        .as_mut()
        .expect("delivery diagnostics")
        .projection_delivery_proof_questions = 2;
    assert!(p7_production_delivery_covers_summary(&summary));
}

#[test]
fn release_identity_accepts_only_the_exact_governed_disk_identity() {
    let dataset = P7TrustedDataset {
        suite: "test_suite",
        file_name: "test.json",
        input_sha256: "1f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
    };
    let runner = P7FrozenRunnerIdentity {
        runner_build_fingerprint:
            "2f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        runner_lock_fingerprint: "3f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        executable_sha256: "4f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        gate_attestation_sha256: "6f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        release_metadata_sha256: "8f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        gate_source_fingerprint: "7f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        gate_source_manifest_sha256:
            "9f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
    };
    let producer_identity = P7ProducerIdentity {
        schema_version: P7_PRODUCER_IDENTITY_SCHEMA_VERSION.to_string(),
        contract_version: P7_CONTRACT_VERSION.to_string(),
        sdk_report_schema_version: MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
        sdk_build_fingerprint: P7_TRUSTED_SDK_BUILD_FINGERPRINT.to_string(),
        runner_build_fingerprint: runner.runner_build_fingerprint.to_string(),
        runner_lock_fingerprint: runner.runner_lock_fingerprint.to_string(),
        executable_sha256: runner.executable_sha256.to_string(),
        build_profile: "release".to_string(),
        input_sha256: dataset.input_sha256.to_string(),
        detail_schema_version: P7_DETAIL_SCHEMA_VERSION.to_string(),
    };
    let mut provenance = P7MergedProvenance {
        schema_version: P7_MERGED_PROVENANCE_SCHEMA_VERSION.to_string(),
        run_id: "test-run".to_string(),
        contract_version: P7_CONTRACT_VERSION.to_string(),
        sdk_report_schema_version: MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
        sdk_build_fingerprint: P7_TRUSTED_SDK_BUILD_FINGERPRINT.to_string(),
        runner_build_fingerprint: runner.runner_build_fingerprint.to_string(),
        runner_lock_fingerprint: runner.runner_lock_fingerprint.to_string(),
        executable_sha256: runner.executable_sha256.to_string(),
        gate_attestation_sha256: runner.gate_attestation_sha256.to_string(),
        release_metadata_sha256: runner.release_metadata_sha256.to_string(),
        gate_source_fingerprint: runner.gate_source_fingerprint.to_string(),
        gate_source_manifest_sha256: runner.gate_source_manifest_sha256.to_string(),
        gate_ids: P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec(),
        cohort_admission_sha256: "a".repeat(64),
        build_profile: "release".to_string(),
        input_sha256: dataset.input_sha256.to_string(),
        detail_schema_version: P7_DETAIL_SCHEMA_VERSION.to_string(),
        producer_identity: P7RecordedProducerIdentity::record(&producer_identity)
            .expect("record producer identity"),
        merged_detail_sha256: "5".repeat(64),
        ordered_shard_digest_manifest: Vec::new(),
    };
    let disk = P7RunnerDiskIdentity {
        runner_build_fingerprint: runner.runner_build_fingerprint.to_string(),
        runner_lock_fingerprint: runner.runner_lock_fingerprint.to_string(),
        executable_sha256: runner.executable_sha256.to_string(),
        executable_canonical_path: PathBuf::from("/tmp/frozen-runner"),
        gate_attestation_sha256: runner.gate_attestation_sha256.to_string(),
        release_metadata_sha256: runner.release_metadata_sha256.to_string(),
        gate_source_fingerprint: runner.gate_source_fingerprint.to_string(),
        gate_source_manifest_sha256: runner.gate_source_manifest_sha256.to_string(),
        gate_ids: P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec(),
    };

    assert!(validate_p7_release_identity_against_disk(&provenance, dataset, &disk).is_ok());
    let mut executable_drift = disk.clone();
    executable_drift.executable_sha256 = "6".repeat(64);
    assert!(
        validate_p7_release_identity_against_disk(&provenance, dataset, &executable_drift,)
            .is_err()
    );
    provenance.gate_attestation_sha256 = "8".repeat(64);
    assert!(validate_p7_release_identity_against_disk(&provenance, dataset, &disk).is_err());
    provenance.gate_attestation_sha256 = runner.gate_attestation_sha256.to_string();
    provenance.gate_source_fingerprint = "9".repeat(64);
    assert!(validate_p7_release_identity_against_disk(&provenance, dataset, &disk).is_err());
    provenance.gate_source_fingerprint = runner.gate_source_fingerprint.to_string();
    provenance.runner_build_fingerprint = "6".repeat(64);
    assert!(validate_p7_release_identity_against_disk(&provenance, dataset, &disk).is_err());
}

#[test]
fn frozen_release_binding_rejects_attestation_source_and_gate_set_drift() {
    let frozen = P7FrozenRunnerIdentity {
        runner_build_fingerprint:
            "2f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        runner_lock_fingerprint: "3f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        executable_sha256: "4f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        gate_attestation_sha256: "6f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        release_metadata_sha256: "8f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        gate_source_fingerprint: "7f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
        gate_source_manifest_sha256:
            "9f3d4f4c5e6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809",
    };
    let disk = P7RunnerDiskIdentity {
        runner_build_fingerprint: frozen.runner_build_fingerprint.to_string(),
        runner_lock_fingerprint: frozen.runner_lock_fingerprint.to_string(),
        executable_sha256: frozen.executable_sha256.to_string(),
        executable_canonical_path: PathBuf::from("/tmp/frozen-runner"),
        gate_attestation_sha256: frozen.gate_attestation_sha256.to_string(),
        release_metadata_sha256: frozen.release_metadata_sha256.to_string(),
        gate_source_fingerprint: frozen.gate_source_fingerprint.to_string(),
        gate_source_manifest_sha256: frozen.gate_source_manifest_sha256.to_string(),
        gate_ids: P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec(),
    };

    validate_p7_frozen_release_binding(frozen, &disk, frozen.gate_source_fingerprint)
        .expect("exact frozen release binding");
    assert!(validate_p7_frozen_release_binding(frozen, &disk, &"9".repeat(64)).is_err());
    let mut attestation_drift = disk.clone();
    attestation_drift.gate_attestation_sha256 = "a".repeat(64);
    assert!(validate_p7_frozen_release_binding(
        frozen,
        &attestation_drift,
        frozen.gate_source_fingerprint,
    )
    .is_err());
    let mut gate_drift = disk;
    gate_drift.gate_ids.swap(0, 1);
    assert!(validate_p7_frozen_release_binding(
        frozen,
        &gate_drift,
        frozen.gate_source_fingerprint,
    )
    .is_err());
}

#[test]
fn p7_preflight_report_requires_run_id() {
    let report = serde_json::json!({
        "sdk_build_fingerprint": "a".repeat(64),
        "runner_build_fingerprint": "b".repeat(64),
        "runner_lock_fingerprint": "c".repeat(64),
        "executable_sha256": "d".repeat(64),
        "executable_canonical_path": "/tmp/frozen-runner",
        "build_profile": "release"
    });

    assert!(serde_json::from_value::<P7RunnerPreflightReport>(report).is_err());
}

#[test]
fn p7_preflight_report_rejects_legacy_release_identity_schema() {
    let legacy = serde_json::json!({
        "run_id": "test-run",
        "sdk_build_fingerprint": "a".repeat(64),
        "runner_build_fingerprint": "d".repeat(64),
        "runner_lock_fingerprint": "e".repeat(64),
        "executable_sha256": "f".repeat(64),
        "executable_canonical_path": "/tmp/frozen-runner",
        "build_profile": "release"
    });

    assert!(serde_json::from_value::<P7RunnerPreflightReport>(legacy).is_err());
}

#[test]
fn p7_provenance_rejects_legacy_release_identity_schema() {
    let legacy = serde_json::json!({
        "run_id": "test-run",
        "contract_version": P7_CONTRACT_VERSION,
        "sdk_report_schema_version": MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
        "sdk_build_fingerprint": "a".repeat(64),
        "runner_build_fingerprint": "b".repeat(64),
        "runner_lock_fingerprint": "c".repeat(64),
        "executable_sha256": "d".repeat(64),
        "build_profile": "release",
        "input_sha256": "e".repeat(64),
        "merged_detail_sha256": "f".repeat(64),
        "ordered_shard_digest_manifest": []
    });

    assert!(serde_json::from_value::<P7MergedProvenance>(legacy).is_err());
}

#[test]
fn p7_preflight_report_requires_canonical_runner_path() {
    let report = serde_json::json!({
        "run_id": "test-run",
        "sdk_build_fingerprint": "a".repeat(64),
        "runner_build_fingerprint": "b".repeat(64),
        "runner_lock_fingerprint": "c".repeat(64),
        "executable_sha256": "d".repeat(64),
        "build_profile": "release"
    });

    assert!(serde_json::from_value::<P7RunnerPreflightReport>(report).is_err());
}

#[test]
fn p7_preflight_report_rejects_verifier_identity_fields() {
    let mut report = serde_json::json!({
        "schema_version": P7_RUNNER_PREFLIGHT_SCHEMA_VERSION,
        "run_id": "test-run",
        "sdk_build_fingerprint": "a".repeat(64),
        "runner_build_fingerprint": "b".repeat(64),
        "runner_lock_fingerprint": "c".repeat(64),
        "executable_sha256": "d".repeat(64),
        "executable_canonical_path": "/tmp/frozen-runner",
        "gate_attestation_sha256": "e".repeat(64),
        "release_metadata_sha256": "f".repeat(64),
        "gate_source_fingerprint": "1".repeat(64),
        "gate_source_manifest_sha256": "2".repeat(64),
        "gate_ids": P7_REQUIRED_RELEASE_GATE_IDS,
        "build_profile": "release"
    });
    serde_json::from_value::<P7RunnerPreflightReport>(report.clone())
        .expect("producer-only preflight shape");
    report["operator_build_fingerprint"] = serde_json::json!("e".repeat(64));
    report["orchestration_fingerprint"] = serde_json::json!("f".repeat(64));
    assert!(serde_json::from_value::<P7RunnerPreflightReport>(report).is_err());
}

struct P7TestReleaseBundle {
    root: PathBuf,
    executable_sha256: String,
    attestation_path: PathBuf,
    metadata_path: PathBuf,
    #[cfg(unix)]
    #[cfg(target_os = "linux")]
    source_manifest_path: PathBuf,
    attestation: P7ReleaseGateAttestation,
    metadata: P7ReleaseMetadata,
    source_manifest: P7ReleaseSourceManifest,
}

fn p7_test_json_bytes<T: Serialize>(value: &T) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(value).expect("serialize release fixture");
    bytes.push(b'\n');
    bytes
}

fn p7_test_gate_receipts(
    sdk_root: &Path,
    runner_root: &Path,
    source_fingerprint: &str,
    tools: &[P7ReleaseToolIdentity],
    environment_sha256: &str,
) -> Vec<P7ReleaseGateReceipt> {
    p7_required_release_gate_specs(sdk_root, runner_root)
        .expect("fixture production gate specs")
        .into_iter()
        .map(|spec| {
            let logical_name = spec.argv.first().expect("fixture gate argv");
            let tool = tools
                .iter()
                .find(|tool| tool.logical_name == *logical_name)
                .expect("fixture gate tool");
            P7ReleaseGateReceipt {
                gate_id: spec.gate_id.to_string(),
                owner_root: spec.owner_root,
                argv: std::iter::once(tool.canonical_path.clone())
                    .chain(spec.argv.into_iter().skip(1))
                    .collect(),
                tool_sha256: tool.sha256.clone(),
                environment_sha256: environment_sha256.to_string(),
                exit_code: 0,
                stdout_sha256: "a".repeat(64),
                stderr_sha256: "b".repeat(64),
                source_fingerprint_after: source_fingerprint.to_string(),
            }
        })
        .collect()
}

fn p7_test_gate_execution_identity() -> (Vec<P7ReleaseToolIdentity>, P7ReleaseEnvironmentAttestation)
{
    let cargo = fs::canonicalize(env!("CARGO")).expect("canonical cargo");
    let bash = fs::canonicalize("/bin/bash").expect("canonical bash");
    let tools = [("bash", bash), ("cargo", cargo)]
        .into_iter()
        .map(|(logical_name, path)| P7ReleaseToolIdentity {
            logical_name: logical_name.to_string(),
            canonical_path: path.to_string_lossy().into_owned(),
            sha256: p7_sha256_file(&path).expect("fixture tool digest"),
            version: "fixture-version".to_string(),
        })
        .collect::<Vec<_>>();
    let variables = BTreeMap::from([
        ("CARGO_NET_OFFLINE".to_string(), "true".to_string()),
        ("LANG".to_string(), "C".to_string()),
        ("LC_ALL".to_string(), "C".to_string()),
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ("RUST_BACKTRACE".to_string(), "0".to_string()),
    ]);
    let sha256 =
        p7_release_gate_environment_sha256(&variables).expect("fixture environment digest");
    (tools, P7ReleaseEnvironmentAttestation { variables, sha256 })
}

fn p7_test_release_bundle(label: &str) -> P7TestReleaseBundle {
    let canonical_temp = fs::canonicalize(std::env::temp_dir()).expect("canonical temp root");
    let root = canonical_temp.join(format!(
        "bm-p7-release-bundle-{label}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let runner_root = root.join("runner");
    fs::create_dir_all(runner_root.join("src")).expect("runner source owner");
    fs::create_dir_all(runner_root.join("tests")).expect("runner test owner");
    for (path, bytes) in [
        (
            runner_root.join("Cargo.toml"),
            b"runner-manifest\n".as_slice(),
        ),
        (runner_root.join("Cargo.lock"), b"runner-lock\n".as_slice()),
        (runner_root.join("build.rs"), b"fn main() {}\n".as_slice()),
        (
            runner_root.join("src/main.rs"),
            b"fn main() {}\n".as_slice(),
        ),
        (
            runner_root.join("run_full_p7_wall.sh"),
            b"wall-v1\n".as_slice(),
        ),
        (
            runner_root.join("run_p7_max_rss.sh"),
            b"rss-v1\n".as_slice(),
        ),
        (
            runner_root.join("tests/run_full_p7_wall_fake_runner_test.sh"),
            b"wall-test-v1\n".as_slice(),
        ),
        (
            runner_root.join("tests/run_p7_max_rss_fake_runner_test.sh"),
            b"rss-test-v1\n".as_slice(),
        ),
    ] {
        fs::write(path, bytes).expect("runner release fixture");
    }
    let executable_bytes = b"release-executable-v1\n";
    let executable_sha256 = format!("{:x}", Sha256::digest(executable_bytes));
    let executable = p7_runner_release_executable_path(&root, &executable_sha256)
        .expect("content-addressed release path");
    let release_dir = executable.parent().expect("release owner");
    fs::create_dir_all(release_dir).expect("release owner directory");
    fs::write(&executable, executable_bytes).expect("release executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&executable)
            .expect("release executable metadata")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&executable, permissions).expect("release executable mode");
    }
    let runner_inputs =
        p7_fingerprint_inputs(&runner_root, &P7_RUNNER_BUILD_INPUTS).expect("runner inputs");
    let identity = P7RunnerBuildIdentity {
        sdk_build_fingerprint: P7_TRUSTED_SDK_BUILD_FINGERPRINT.to_string(),
        runner_build_fingerprint: p7_fingerprint_files_with_contract(
            &runner_root,
            &runner_inputs,
            P7_RUNNER_BUILD_FINGERPRINT_CONTRACT,
        )
        .expect("runner build fingerprint"),
        runner_lock_fingerprint: p7_sha256_file(&runner_root.join("Cargo.lock"))
            .expect("runner lock fingerprint"),
        executable_sha256: executable_sha256.clone(),
        build_profile: "release".to_string(),
    };
    let sdk_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(|path| fs::canonicalize(path).ok())
        .expect("canonical SDK root");
    let canonical_runner_root = fs::canonicalize(&runner_root).expect("canonical runner root");
    let source_manifest = p7_release_gate_source_manifest(&sdk_root, &canonical_runner_root)
        .expect("fixture release source manifest");
    let source_fingerprint = source_manifest.source_fingerprint.clone();
    let source_manifest_path = release_dir.join(P7_RELEASE_GATE_SOURCE_MANIFEST_FILE_NAME);
    let source_manifest_bytes = p7_test_json_bytes(&source_manifest);
    fs::write(&source_manifest_path, &source_manifest_bytes).expect("release source manifest");
    let source_manifest_sha256 = format!("{:x}", Sha256::digest(&source_manifest_bytes));
    let (tools, environment) = p7_test_gate_execution_identity();
    let attestation = P7ReleaseGateAttestation {
        schema_version: P7_RELEASE_GATE_ATTESTATION_SCHEMA_VERSION.to_string(),
        orchestrator_contract: P7_RELEASE_GATE_ORCHESTRATOR_CONTRACT.to_string(),
        plan: p7_release_gate_plan(),
        identity: identity.clone(),
        source_fingerprint: source_fingerprint.clone(),
        source_manifest_sha256: source_manifest_sha256.clone(),
        gates: p7_test_gate_receipts(
            &sdk_root,
            &canonical_runner_root,
            &source_fingerprint,
            &tools,
            &environment.sha256,
        ),
        tools,
        environment,
    };
    let attestation_path = release_dir.join(P7_RELEASE_GATE_ATTESTATION_FILE_NAME);
    let attestation_bytes = p7_test_json_bytes(&attestation);
    fs::write(&attestation_path, &attestation_bytes).expect("release attestation");
    let metadata = P7ReleaseMetadata {
        schema_version: P7_RELEASE_METADATA_SCHEMA_VERSION.to_string(),
        canonical_executable_path: executable.to_string_lossy().into_owned(),
        identity,
        gate_attestation_sha256: format!("{:x}", Sha256::digest(&attestation_bytes)),
        gate_source_fingerprint: source_fingerprint,
        gate_source_manifest_sha256: source_manifest_sha256,
        gate_ids: P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec(),
    };
    let metadata_path = release_dir.join(P7_RELEASE_METADATA_FILE_NAME);
    fs::write(&metadata_path, p7_test_json_bytes(&metadata)).expect("release metadata");
    P7TestReleaseBundle {
        root,
        executable_sha256,
        attestation_path,
        metadata_path,
        #[cfg(unix)]
        #[cfg(target_os = "linux")]
        source_manifest_path,
        attestation,
        metadata,
        source_manifest,
    }
}

#[cfg(unix)]
#[cfg(target_os = "linux")]
fn p7_test_write_release_governance(bundle: &mut P7TestReleaseBundle) {
    let release_dir = p7_runner_release_executable_path(&bundle.root, &bundle.executable_sha256)
        .expect("test release path")
        .parent()
        .expect("test release owner")
        .to_path_buf();
    bundle.attestation_path = release_dir.join(P7_RELEASE_GATE_ATTESTATION_FILE_NAME);
    bundle.metadata_path = release_dir.join(P7_RELEASE_METADATA_FILE_NAME);
    bundle.source_manifest_path = release_dir.join(P7_RELEASE_GATE_SOURCE_MANIFEST_FILE_NAME);
    let source_manifest_bytes = p7_test_json_bytes(&bundle.source_manifest);
    fs::write(&bundle.source_manifest_path, &source_manifest_bytes)
        .expect("write test release source manifest");
    let source_manifest_sha256 = format!("{:x}", Sha256::digest(&source_manifest_bytes));
    bundle.attestation.source_manifest_sha256 = source_manifest_sha256.clone();
    let attestation_bytes = p7_test_json_bytes(&bundle.attestation);
    fs::write(&bundle.attestation_path, &attestation_bytes)
        .expect("write test release attestation");
    bundle.metadata.identity = bundle.attestation.identity.clone();
    bundle.metadata.canonical_executable_path = release_dir
        .join(P7_RUNNER_RELEASE_FILE_NAME)
        .to_string_lossy()
        .into_owned();
    bundle.metadata.gate_attestation_sha256 = format!("{:x}", Sha256::digest(&attestation_bytes));
    bundle.metadata.gate_source_fingerprint = bundle.attestation.source_fingerprint.clone();
    bundle.metadata.gate_source_manifest_sha256 = source_manifest_sha256;
    bundle.metadata.gate_ids = bundle
        .attestation
        .gates
        .iter()
        .map(|gate| gate.gate_id.clone())
        .collect();
    fs::write(&bundle.metadata_path, p7_test_json_bytes(&bundle.metadata))
        .expect("write test release metadata");
}

#[cfg(unix)]
#[cfg(target_os = "linux")]
fn p7_test_republish_executable(bundle: &mut P7TestReleaseBundle, bytes: &[u8]) {
    bundle.executable_sha256 = format!("{:x}", Sha256::digest(bytes));
    let executable = p7_runner_release_executable_path(&bundle.root, &bundle.executable_sha256)
        .expect("republished executable path");
    fs::create_dir_all(executable.parent().expect("republished release owner"))
        .expect("republished release owner");
    fs::write(&executable, bytes).expect("republished executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&executable)
            .expect("republished executable metadata")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&executable, permissions).expect("republished executable mode");
    }
    bundle.attestation.identity.executable_sha256 = bundle.executable_sha256.clone();
    p7_test_write_release_governance(bundle);
}

#[cfg(unix)]
#[cfg(target_os = "linux")]
fn p7_test_rebind_gate_source(bundle: &mut P7TestReleaseBundle, source_fingerprint: &str) {
    bundle.attestation.source_fingerprint = source_fingerprint.to_string();
    bundle.source_manifest.source_fingerprint = source_fingerprint.to_string();
    for receipt in &mut bundle.attestation.gates {
        receipt.source_fingerprint_after = source_fingerprint.to_string();
    }
    p7_test_write_release_governance(bundle);
}

#[test]
fn runner_disk_identity_requires_exact_release_governance_bundle() {
    let bundle = p7_test_release_bundle("valid");
    let disk = p7_runner_disk_identity_for_release_sha(&bundle.root, &bundle.executable_sha256)
        .expect("valid release governance bundle");

    assert_eq!(
        disk.gate_attestation_sha256,
        bundle.metadata.gate_attestation_sha256
    );
    assert_eq!(
        disk.gate_source_fingerprint,
        bundle.source_manifest.source_fingerprint
    );
    assert_eq!(
        disk.gate_ids,
        P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec()
    );
    assert!(is_sha256(&disk.release_metadata_sha256));

    let _ = fs::remove_dir_all(bundle.root);
}

#[test]
fn public_release_bundle_verifier_uses_explicit_source_locator_and_one_session() {
    let bundle = p7_test_release_bundle("public-verifier");
    let sdk_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(|path| fs::canonicalize(path).ok())
        .expect("canonical SDK root");
    let runner_source_root =
        fs::canonicalize(bundle.root.join("runner")).expect("canonical runner source root");
    let (verified, receipt) = verify_p7_published_release_bundle_with_receipt(
        &bundle.root,
        &sdk_root,
        &runner_source_root,
        &bundle.executable_sha256,
    )
    .expect("public retained release verifier");

    assert_eq!(
        verified.identity.runner_build_fingerprint,
        bundle.metadata.identity.runner_build_fingerprint
    );
    assert_eq!(
        verified.identity.runner_lock_fingerprint,
        bundle.metadata.identity.runner_lock_fingerprint
    );
    assert_eq!(
        verified.identity.executable_sha256,
        bundle.metadata.identity.executable_sha256
    );
    assert_eq!(
        verified.identity.gate_attestation_sha256,
        bundle.metadata.gate_attestation_sha256
    );
    assert_eq!(
        verified.executable_canonical_path,
        p7_runner_release_executable_path(&bundle.root, &bundle.executable_sha256)
            .expect("expected release executable")
    );
    assert!(receipt.passed);
    assert_eq!(receipt.unique_artifact_count, receipt.full_read_pass_count);
    assert_eq!(receipt.duplicate_artifact_count, 0);

    let _ = fs::remove_dir_all(bundle.root);
}

#[test]
fn runner_disk_identity_rejects_metadata_and_gate_receipt_tampering() {
    let mut metadata_bundle = p7_test_release_bundle("metadata-tamper");
    metadata_bundle.metadata.gate_ids.swap(0, 1);
    fs::write(
        &metadata_bundle.metadata_path,
        p7_test_json_bytes(&metadata_bundle.metadata),
    )
    .expect("tampered release metadata");
    assert!(p7_runner_disk_identity_for_release_sha(
        &metadata_bundle.root,
        &metadata_bundle.executable_sha256,
    )
    .is_err());

    let mut identity_bundle = p7_test_release_bundle("identity-tamper");
    identity_bundle.metadata.identity.runner_lock_fingerprint = "9".repeat(64);
    fs::write(
        &identity_bundle.metadata_path,
        p7_test_json_bytes(&identity_bundle.metadata),
    )
    .expect("tampered release identity");
    assert!(p7_runner_disk_identity_for_release_sha(
        &identity_bundle.root,
        &identity_bundle.executable_sha256,
    )
    .is_err());

    let mut receipt_bundle = p7_test_release_bundle("receipt-tamper");
    receipt_bundle.attestation.gates[0].exit_code = 9;
    let attestation_bytes = p7_test_json_bytes(&receipt_bundle.attestation);
    fs::write(&receipt_bundle.attestation_path, &attestation_bytes)
        .expect("tampered release attestation");
    receipt_bundle.metadata.gate_attestation_sha256 =
        format!("{:x}", Sha256::digest(&attestation_bytes));
    fs::write(
        &receipt_bundle.metadata_path,
        p7_test_json_bytes(&receipt_bundle.metadata),
    )
    .expect("metadata rebound to failed receipt");
    assert!(p7_runner_disk_identity_for_release_sha(
        &receipt_bundle.root,
        &receipt_bundle.executable_sha256,
    )
    .is_err());

    let _ = fs::remove_dir_all(metadata_bundle.root);
    let _ = fs::remove_dir_all(identity_bundle.root);
    let _ = fs::remove_dir_all(receipt_bundle.root);
}

#[cfg(unix)]
#[test]
fn runner_disk_identity_rejects_symlinked_release_governance_file() {
    use std::os::unix::fs::symlink;

    let bundle = p7_test_release_bundle("attestation-symlink");
    let replacement = bundle.root.join("attestation-copy.json");
    fs::rename(&bundle.attestation_path, &replacement).expect("move attestation");
    symlink(&replacement, &bundle.attestation_path).expect("symlink attestation");

    assert!(
        p7_runner_disk_identity_for_release_sha(&bundle.root, &bundle.executable_sha256,).is_err()
    );

    let _ = fs::remove_dir_all(bundle.root);
}

#[test]
fn runner_disk_identity_tracks_exact_build_inputs_lock_and_executable() {
    let bundle = p7_test_release_bundle("identity-drift");
    let root = bundle.root;
    let executable_sha256 = bundle.executable_sha256;
    let runner = root.join("runner");
    let executable = p7_runner_release_executable_path(&root, &executable_sha256)
        .expect("content-addressed runner path");
    let original = p7_runner_disk_identity_for_release_sha(&root, &executable_sha256)
        .expect("initial runner identity");
    let producer = P7MergedProvenance {
        runner_build_fingerprint: original.runner_build_fingerprint.clone(),
        runner_lock_fingerprint: original.runner_lock_fingerprint.clone(),
        executable_sha256: original.executable_sha256.clone(),
        gate_attestation_sha256: original.gate_attestation_sha256.clone(),
        release_metadata_sha256: original.release_metadata_sha256.clone(),
        gate_source_fingerprint: original.gate_source_fingerprint.clone(),
        gate_source_manifest_sha256: original.gate_source_manifest_sha256.clone(),
        gate_ids: original.gate_ids.clone(),
        ..P7MergedProvenance::default()
    };
    validate_p7_runner_disk_provenance(&producer, &original)
        .expect("producer must match the exact runner bytes");

    fs::create_dir_all(runner.join("target/debug")).expect("debug target");
    fs::write(runner.join("target/debug/noise"), b"not a build input").expect("target noise");
    assert_eq!(
        p7_runner_disk_identity_for_release_sha(&root, &executable_sha256)
            .expect("identity after target noise"),
        original
    );

    fs::write(
        runner.join("src/main.rs"),
        b"fn main() { println!(\"v2\"); }\n",
    )
    .expect("changed runner source");
    assert!(p7_runner_disk_identity_for_release_sha(&root, &executable_sha256).is_err());

    fs::write(runner.join("src/main.rs"), b"fn main() {}\n").expect("restore runner source");
    fs::write(runner.join("Cargo.lock"), b"runner-lock-v2\n").expect("changed runner lock");
    assert!(p7_runner_disk_identity_for_release_sha(&root, &executable_sha256).is_err());
    fs::write(runner.join("Cargo.lock"), b"runner-lock\n").expect("restore runner lock");
    fs::write(&executable, b"binary-v2\n").expect("replace release bytes");
    assert!(p7_runner_disk_identity_for_release_sha(&root, &executable_sha256).is_err());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn runner_build_fingerprint_streams_each_length_prefixed_file() {
    struct BoundedReader {
        inner: std::io::Cursor<Vec<u8>>,
        largest_buffer: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl Read for BoundedReader {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            self.largest_buffer
                .set(self.largest_buffer.get().max(buffer.len()));
            self.inner.read(buffer)
        }
    }

    let content = (0..(64 * 1024 * 3 + 17))
        .map(|index| (index % 251) as u8)
        .collect::<Vec<_>>();
    let largest_buffer = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut reader = BoundedReader {
        inner: std::io::Cursor::new(content.clone()),
        largest_buffer: largest_buffer.clone(),
    };
    let mut actual = Sha256::new();
    p7_hash_fingerprint_reader(&mut actual, content.len() as u64, &mut reader)
        .expect("streamed fingerprint field");

    let mut expected = Sha256::new();
    expected.update((content.len() as u64).to_le_bytes());
    expected.update(&content);
    assert_eq!(
        format!("{:x}", actual.finalize()),
        format!("{:x}", expected.finalize())
    );
    assert!(largest_buffer.get() <= 64 * 1024);
}

#[cfg(unix)]
#[test]
fn runner_preflight_never_executes_target_release_instead_of_content_addressed_release() {
    use std::os::unix::fs::PermissionsExt;

    let root =
        std::env::temp_dir().join(format!("bm-p7-alternate-executable-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let runner = root.join("runner");
    fs::create_dir_all(runner.join("src")).expect("runner src");
    fs::create_dir_all(runner.join("target/release")).expect("runner target");
    fs::write(runner.join("Cargo.toml"), b"[package]\nname='fixture'\n").expect("runner manifest");
    fs::write(runner.join("Cargo.lock"), b"lock-v1\n").expect("runner lock");
    fs::write(runner.join("build.rs"), b"fn main() {}\n").expect("runner build script");
    fs::write(runner.join("src/main.rs"), b"fn main() {}\n").expect("runner source");
    fs::write(runner.join("run_full_p7_wall.sh"), b"wall\n").expect("wall script");
    fs::write(runner.join("run_p7_max_rss.sh"), b"rss\n").expect("RSS script");
    let marker = root.join("target-release-executed");
    let alternate = runner.join("target/release/beetle-memory-external-bench-runner");
    fs::write(
        &alternate,
        format!("#!/bin/sh\n: > '{}'\nexit 1\n", marker.display()),
    )
    .expect("alternate executable");
    let mut permissions = fs::metadata(&alternate)
        .expect("alternate executable metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&alternate, permissions).expect("alternate executable permissions");

    let executable_sha256 = p7_sha256_file(&alternate).expect("target executable digest");
    let runner_inputs =
        p7_fingerprint_inputs(&runner, &P7_RUNNER_BUILD_INPUTS).expect("runner build inputs");
    let frozen = P7FrozenRunnerIdentity {
        runner_build_fingerprint: Box::leak(
            p7_fingerprint_files_with_contract(
                &runner,
                &runner_inputs,
                P7_RUNNER_BUILD_FINGERPRINT_CONTRACT,
            )
            .expect("runner build fingerprint")
            .into_boxed_str(),
        ),
        runner_lock_fingerprint: Box::leak(
            p7_sha256_file(&runner.join("Cargo.lock"))
                .expect("runner lock fingerprint")
                .into_boxed_str(),
        ),
        executable_sha256: Box::leak(executable_sha256.into_boxed_str()),
        gate_attestation_sha256: Box::leak("1".repeat(64).into_boxed_str()),
        release_metadata_sha256: Box::leak("3".repeat(64).into_boxed_str()),
        gate_source_fingerprint: Box::leak("2".repeat(64).into_boxed_str()),
        gate_source_manifest_sha256: Box::leak("4".repeat(64).into_boxed_str()),
    };
    let sdk_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("SDK root");

    assert!(preflight_p7_runner_release_with_frozen(&root, sdk_root, frozen, "test-run").is_err());
    assert!(
        !marker.exists(),
        "target/release must never be executed as the frozen runner"
    );
    let _ = fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn runner_preflight_rejects_a_symlinked_frozen_executable() {
    use std::os::unix::fs::symlink;

    let root = std::env::temp_dir().join(format!("bm-p7-symlinked-runner-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let runner = root.join("runner");
    fs::create_dir_all(runner.join("src")).expect("runner src");
    fs::write(runner.join("Cargo.toml"), b"[package]\nname='fixture'\n").expect("runner manifest");
    fs::write(runner.join("Cargo.lock"), b"lock-v1\n").expect("runner lock");
    fs::write(runner.join("build.rs"), b"fn main() {}\n").expect("runner build script");
    fs::write(runner.join("src/main.rs"), b"fn main() {}\n").expect("runner source");

    let alternate = root.join("alternate-runner");
    fs::write(&alternate, b"alternate executable bytes\n").expect("alternate executable");
    let executable_sha256 = p7_sha256_file(&alternate).expect("alternate digest");
    let executable = p7_runner_release_executable_path(&root, &executable_sha256)
        .expect("content-addressed runner path");
    fs::create_dir_all(executable.parent().expect("release parent")).expect("release directory");
    symlink(&alternate, &executable).expect("symlinked frozen executable");

    assert!(p7_runner_disk_identity_for_release_sha(&root, &executable_sha256).is_err());
    let _ = fs::remove_dir_all(root);
}

#[cfg(target_os = "linux")]
#[test]
fn runner_preflight_rejects_stale_embedded_executable_identity() {
    let mut bundle = p7_test_release_bundle("stale-embedded-identity");
    let root = bundle.root.clone();
    let identity = bundle.attestation.identity.clone();
    let marker = root.join("identity-command-executed");
    let executable_body = format!(
        "#!/bin/sh\n: > '{}'\nprintf '%s\\n' '{{\"sdk_build_fingerprint\":\"{}\",\"runner_build_fingerprint\":\"{}\",\"runner_lock_fingerprint\":\"{}\",\"build_profile\":\"release\",\"executable_sha256\":\"{}\"}}'\n",
        marker.display(),
        identity.sdk_build_fingerprint,
        identity.runner_build_fingerprint,
        identity.runner_lock_fingerprint,
        "0".repeat(64),
    );
    p7_test_republish_executable(&mut bundle, executable_body.as_bytes());
    let sdk_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(|path| fs::canonicalize(path).ok())
        .expect("canonical SDK root");
    let fresh_gate_source = p7_release_gate_source_fingerprint(&sdk_root, &root.join("runner"))
        .expect("fresh gate source fingerprint");
    p7_test_rebind_gate_source(&mut bundle, &fresh_gate_source);
    let disk = p7_runner_disk_identity_for_release_sha(&root, &bundle.executable_sha256)
        .expect("runner disk identity");
    let frozen = P7FrozenRunnerIdentity {
        runner_build_fingerprint: Box::leak(disk.runner_build_fingerprint.clone().into_boxed_str()),
        runner_lock_fingerprint: Box::leak(disk.runner_lock_fingerprint.clone().into_boxed_str()),
        executable_sha256: Box::leak(disk.executable_sha256.clone().into_boxed_str()),
        gate_attestation_sha256: Box::leak(disk.gate_attestation_sha256.clone().into_boxed_str()),
        release_metadata_sha256: Box::leak(disk.release_metadata_sha256.clone().into_boxed_str()),
        gate_source_fingerprint: Box::leak(disk.gate_source_fingerprint.clone().into_boxed_str()),
        gate_source_manifest_sha256: Box::leak(
            disk.gate_source_manifest_sha256.clone().into_boxed_str(),
        ),
    };

    let error = preflight_p7_runner_release_with_frozen(&root, &sdk_root, frozen, "test-run")
        .expect_err("stale embedded identity must fail closed");
    assert!(
        marker.is_file(),
        "frozen runner identity was not executed: {error:?}"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn release_shard_full_run_coordinates_reject_question_index() {
    let mut shard = serde_json::json!({
        "limit": null,
        "question_limit": null,
        "question_index": null
    });
    validate_p7_release_shard_full_run(&shard).expect("full release shard");

    shard["question_index"] = serde_json::json!(0);
    assert!(validate_p7_release_shard_full_run(&shard).is_err());
}

#[test]
fn frozen_runner_identity_contract_is_structurally_valid() {
    let identity = P7FrozenRunnerIdentity {
        runner_build_fingerprint:
            "1111111111111111111111111111111111111111111111111111111111111111",
        runner_lock_fingerprint: "2222222222222222222222222222222222222222222222222222222222222222",
        executable_sha256: "3333333333333333333333333333333333333333333333333333333333333333",
        gate_attestation_sha256: "4444444444444444444444444444444444444444444444444444444444444444",
        release_metadata_sha256: "6666666666666666666666666666666666666666666666666666666666666666",
        gate_source_fingerprint: "5555555555555555555555555555555555555555555555555555555555555555",
        gate_source_manifest_sha256:
            "7777777777777777777777777777777777777777777777777777777777777777",
    };
    assert!(is_sha256(identity.runner_build_fingerprint));
    assert!(is_sha256(identity.runner_lock_fingerprint));
    assert!(is_sha256(identity.executable_sha256));
    assert!(is_sha256(identity.gate_attestation_sha256));
    assert!(is_sha256(identity.release_metadata_sha256));
    assert!(is_sha256(identity.gate_source_fingerprint));
    assert!(is_sha256(identity.gate_source_manifest_sha256));
}

#[test]
fn producer_identity_preserves_recorded_detail_schema_without_verifier_backfill() {
    let provenance = P7MergedProvenance {
        detail_schema_version: "p7_question_detail_fixture_v0".to_string(),
        producer_identity: P7RecordedProducerIdentity::record(&P7ProducerIdentity {
            detail_schema_version: "p7_question_detail_fixture_v0".to_string(),
            ..P7ProducerIdentity {
                schema_version: P7_PRODUCER_IDENTITY_SCHEMA_VERSION.to_string(),
                contract_version: String::new(),
                sdk_report_schema_version: 0,
                sdk_build_fingerprint: String::new(),
                runner_build_fingerprint: String::new(),
                runner_lock_fingerprint: String::new(),
                executable_sha256: String::new(),
                build_profile: String::new(),
                input_sha256: String::new(),
                detail_schema_version: String::new(),
            }
        })
        .expect("record fixture producer identity"),
        ..P7MergedProvenance::default()
    };

    assert_eq!(
        p7_producer_identity(&provenance)
            .expect("recorded producer identity")
            .detail_schema_version,
        "p7_question_detail_fixture_v0"
    );
}

#[test]
fn recorded_producer_identity_rejects_digest_tamper_and_noncanonical_original() {
    let mut recorded = P7RecordedProducerIdentity::record(&serde_json::json!({
        "a": 1,
        "b": 2,
    }))
    .expect("record producer identity fixture");
    recorded.canonical_identity_sha256 = "0".repeat(64);
    assert!(recorded.parse::<serde_json::Value>().is_err());

    let noncanonical = r#"{"b":2,"a":1}"#.to_string();
    let recorded = P7RecordedProducerIdentity {
        schema_version: P7_RECORDED_PRODUCER_IDENTITY_SCHEMA_VERSION.to_string(),
        canonical_identity_sha256: format!("{:x}", Sha256::digest(noncanonical.as_bytes())),
        canonical_identity: noncanonical,
    };
    assert!(recorded.parse::<serde_json::Value>().is_err());
}

#[test]
fn verifier_release_manifest_binds_release_profile_content_address_and_source_anchor() {
    let executable_sha256 = "1".repeat(64);
    let source_anchor = "2".repeat(64);
    let manifest_sha256 = "3".repeat(64);
    let features = vec!["alpha".to_string(), "beta".to_string()];
    let manifest = P7VerifierReleaseManifest {
        schema_version: P7_VERIFIER_RELEASE_MANIFEST_SCHEMA_VERSION.to_string(),
        executable_file_name: "bm-w4-external-noisy-wall".to_string(),
        executable_sha256: executable_sha256.clone(),
        build_profile: "release".to_string(),
        build_features: features.clone(),
        verification_policy_contract: P7_VERIFICATION_POLICY_CONTRACT.to_string(),
        verification_schema_version: P7_VERIFICATION_RECEIPT_SCHEMA_VERSION.to_string(),
        source_anchor_sha256: source_anchor.clone(),
        frozen_anchor_sha256: P7_FROZEN_ANCHOR_SHA256.to_string(),
        anchor_generator_receipt_sha256: P7_FROZEN_ANCHOR_GENERATOR_RECEIPT_SHA256.to_string(),
    };
    p7_validate_verifier_release_manifest(
        &manifest,
        "bm-w4-external-noisy-wall",
        &executable_sha256,
        &executable_sha256,
        "release",
        &features,
        &source_anchor,
        &manifest_sha256,
    )
    .expect("exact verifier release manifest");

    for tampered in [
        P7VerifierReleaseManifest {
            build_profile: "debug".to_string(),
            ..manifest.clone()
        },
        P7VerifierReleaseManifest {
            source_anchor_sha256: "4".repeat(64),
            ..manifest.clone()
        },
        P7VerifierReleaseManifest {
            build_features: vec!["beta".to_string(), "alpha".to_string()],
            ..manifest.clone()
        },
    ] {
        assert!(p7_validate_verifier_release_manifest(
            &tampered,
            "bm-w4-external-noisy-wall",
            &executable_sha256,
            &executable_sha256,
            "release",
            &features,
            &source_anchor,
            &manifest_sha256,
        )
        .is_err());
    }
    assert!(p7_validate_verifier_release_manifest(
        &manifest,
        "bm-w4-external-noisy-wall",
        &executable_sha256,
        &"9".repeat(64),
        "release",
        &features,
        &source_anchor,
        &manifest_sha256,
    )
    .is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn v1_immutable_producer_cohort_passes_full_preflight_under_v2_verifier() {
    let mut bundle = p7_test_release_bundle("v1-producer-v2-verifier");
    let release_identity = bundle.attestation.identity.clone();
    let executable_body = format!(
        "#!/bin/sh\nsha=${{BM_P7_RETAINED_EXECUTABLE_SHA256:?}}\nprintf '%s\\n' '{{\"sdk_build_fingerprint\":\"{}\",\"runner_build_fingerprint\":\"{}\",\"runner_lock_fingerprint\":\"{}\",\"executable_sha256\":\"'\"$sha\"'\",\"build_profile\":\"release\"}}'\n",
        release_identity.sdk_build_fingerprint,
        release_identity.runner_build_fingerprint,
        release_identity.runner_lock_fingerprint,
    );
    p7_test_republish_executable(&mut bundle, executable_body.as_bytes());
    let disk = p7_runner_disk_identity_for_release_sha(&bundle.root, &bundle.executable_sha256)
        .expect("immutable V1 producer release");
    let preflight = P7RunnerPreflightReport {
        schema_version: P7_RUNNER_PREFLIGHT_SCHEMA_VERSION.to_string(),
        run_id: "test-run".to_string(),
        sdk_build_fingerprint: bundle.attestation.identity.sdk_build_fingerprint.clone(),
        runner_build_fingerprint: disk.runner_build_fingerprint.clone(),
        runner_lock_fingerprint: disk.runner_lock_fingerprint.clone(),
        executable_sha256: disk.executable_sha256.clone(),
        executable_canonical_path: disk
            .executable_canonical_path
            .to_string_lossy()
            .into_owned(),
        gate_attestation_sha256: disk.gate_attestation_sha256.clone(),
        release_metadata_sha256: disk.release_metadata_sha256.clone(),
        gate_source_fingerprint: disk.gate_source_fingerprint.clone(),
        gate_source_manifest_sha256: disk.gate_source_manifest_sha256.clone(),
        gate_ids: disk.gate_ids.clone(),
        build_profile: "release".to_string(),
    };
    validate_p7_producer_preflight_report(&bundle.root, "test-run", &preflight)
        .expect("V2 operator must validate the immutable producer preflight");
    let preflight_bytes = serde_json::to_vec(&preflight).expect("producer preflight bytes");
    assert!(!preflight_bytes
        .windows(b"operator_build_fingerprint".len())
        .any(|window| window == b"operator_build_fingerprint"));
    assert!(!preflight_bytes
        .windows(b"orchestration_fingerprint".len())
        .any(|window| window == b"orchestration_fingerprint"));

    let producer = P7ProducerIdentity {
        schema_version: P7_PRODUCER_IDENTITY_SCHEMA_VERSION.to_string(),
        contract_version: P7_CONTRACT_VERSION.to_string(),
        sdk_report_schema_version: MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
        sdk_build_fingerprint: "1".repeat(64),
        runner_build_fingerprint: "2".repeat(64),
        runner_lock_fingerprint: "3".repeat(64),
        executable_sha256: "4".repeat(64),
        build_profile: "release".to_string(),
        input_sha256: "5".repeat(64),
        detail_schema_version: P7_DETAIL_SCHEMA_VERSION.to_string(),
    };
    let producer_digest = p7_json_digest(&producer).expect("producer digest");
    let cohort_entries = vec![(
        "locomo".to_string(),
        "6".repeat(64),
        producer_digest.clone(),
        "7".repeat(64),
    )];
    let first_verifier = p7_verifier_identity(
        &"8".repeat(64),
        &"a".repeat(64),
        "release",
        vec!["producer-v1".to_string()],
        &"c".repeat(64),
        &"8".repeat(64),
    );
    let next_verifier = p7_verifier_identity(
        &"9".repeat(64),
        &"b".repeat(64),
        "release",
        vec![
            "strict-locator-v2".to_string(),
            "typed-applicability-v2".to_string(),
        ],
        &"d".repeat(64),
        &"9".repeat(64),
    );

    let first = p7_verification_receipt_for_cohort_entries(&cohort_entries, &first_verifier)
        .expect("first verification receipt");
    let next = p7_verification_receipt_for_cohort_entries(&cohort_entries, &next_verifier)
        .expect("next verification receipt");

    assert_eq!(first.cohort_digest, next.cohort_digest);
    assert_eq!(cohort_entries[0].2, producer_digest);
    assert_ne!(first.verifier_digest, next.verifier_digest);
    assert_ne!(first.receipt_digest, next.receipt_digest);
    assert_eq!(
        serde_json::to_vec(&preflight).expect("unchanged producer preflight"),
        preflight_bytes
    );
    let _ = fs::remove_dir_all(bundle.root);
}

#[test]
fn dataset_stream_rebuilds_identity_and_hashes_exact_bytes() {
    let path = std::env::temp_dir().join(format!("bm-p7-dataset-{}.json", std::process::id()));
    let bytes = br#"[{"question_id":"q-1","question":"Q","answer_session_ids":["D1"]}]"#;
    fs::write(&path, bytes).expect("write dataset fixture");
    let dataset = P7TrustedDataset {
        suite: "longmemeval_oracle",
        file_name: "fixture.json",
        input_sha256: "84c317644a0265265c91c7e13510dc5cd36c6634532904ee1484f2dbbc26bc00",
    };

    let mut file = File::open(&path).expect("open dataset fixture");
    let expected =
        load_p7_dataset_expectation(&mut file, dataset, 1).expect("dataset should verify");
    assert_eq!(expected.samples_by_shard, vec![1]);
    assert_eq!(expected.questions_by_shard[0][0].question_id, "q-1");

    fs::write(&path, [bytes.as_slice(), b"\n"].concat()).expect("tamper dataset bytes");
    let mut tampered = File::open(&path).expect("reopen tampered dataset fixture");
    assert!(load_p7_dataset_expectation(&mut tampered, dataset, 1).is_err());
    let _ = fs::remove_file(path);
}

#[test]
fn dataset_stream_enforces_object_allocation_ceiling_before_growth() {
    fn fixture(object_bytes: usize) -> Vec<u8> {
        let prefix = br#"{"padding":""#;
        let suffix = br#""}"#;
        let padding = object_bytes
            .checked_sub(prefix.len() + suffix.len())
            .expect("object ceiling must fit JSON framing");
        let mut bytes = Vec::with_capacity(object_bytes + 2);
        bytes.push(b'[');
        bytes.extend_from_slice(prefix);
        bytes.extend(std::iter::repeat_n(b'a', padding));
        bytes.extend_from_slice(suffix);
        bytes.push(b']');
        bytes
    }

    const LIMIT: usize = 64;
    let mut exact =
        P7JsonArrayObjectStream::with_object_limit(std::io::Cursor::new(fixture(LIMIT)), LIMIT);
    assert!(exact
        .next_object()
        .expect("exact-boundary object")
        .is_some());
    assert!(exact.next_object().expect("array terminator").is_none());
    exact.finish().expect("exact-boundary stream");

    let mut plus_one =
        P7JsonArrayObjectStream::with_object_limit(std::io::Cursor::new(fixture(LIMIT + 1)), LIMIT);
    assert!(plus_one.next_object().is_err());
}

#[test]
fn packaged_build_cannot_issue_a_p7_verifier_release_identity() {
    p7_validate_build_source_attestation(P7_WORKSPACE_BUILD_SOURCE_ATTESTATION)
        .expect("workspace source attestation");

    let error = p7_validate_build_source_attestation("packaged_unattested")
        .expect_err("packaged source must fail closed");

    assert!(error
        .to_string()
        .contains("requires an attested workspace source build"));
}

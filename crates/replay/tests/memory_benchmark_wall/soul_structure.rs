use super::*;

#[test]
fn required_or_expected_soul_evidence_does_not_count_as_provided() {
    let baseline = load_memory_benchmark_fixture_dir(fixture_root()).unwrap();
    assert!(
        run_memory_benchmark_wall(&baseline)
            .soul_kernel_judge
            .release_gate_passed
    );
    for (key, reason) in [
        ("soul_feedback_report", "soul_feedback_report_missing"),
        ("soul_life_facets", "soul_life_slot_gate_missing"),
        (
            "self_owned_update_candidates",
            "soul_life_slot_gate_missing",
        ),
    ] {
        let mut cases = baseline.clone();
        for fixture in &mut cases {
            fixture.semantic_contract.provided_keys.retain(|s| s != key);
        }
        let judge = run_memory_benchmark_wall(&cases).soul_kernel_judge;
        assert!(
            !judge.release_gate_passed,
            "{key} counted without provision"
        );
        assert!(judge.blocked_reasons.iter().any(|s| s == reason));
    }
}

#[test]
fn life_slot_keys_from_different_fixtures_do_not_prove_continuity() {
    let mut cases = load_memory_benchmark_fixture_dir(fixture_root()).unwrap();
    let key = "self_owned_update_candidates";
    for fixture in &mut cases {
        let contract = &mut fixture.semantic_contract;
        contract.provided_keys.retain(|s| s != key);
        contract.required_keys.retain(|s| s != key);
        if fixture.fixture_id == "soul-regression-full-baseline" {
            contract.provided_keys.push(key.into());
        }
    }
    let report = run_memory_benchmark_wall(&cases);
    assert!(report.semantic_failures.is_empty());
    assert!(!report.soul_kernel_judge.life_slot_gate_passed);
    assert!(!report.passed);
}

#[test]
fn surface_and_required_marker_cannot_replace_projection_or_tool_evidence() {
    let mut cases = load_memory_benchmark_fixture_dir(fixture_root()).unwrap();
    for fixture in &mut cases {
        let contract = &mut fixture.semantic_contract;
        contract
            .provided_keys
            .retain(|s| s != "subject_projection_report");
        if contract
            .provided_keys
            .iter()
            .any(|s| s == "gateway_host_tools_no_cold_route")
        {
            contract
                .observed_markers
                .retain(|s| s != "host fallback required");
        }
    }
    let report = run_memory_benchmark_wall(&cases);
    assert!(!report.subject_projection_judge.projection_report_covered);
    assert!(
        !report
            .agent_tool_experience_judge
            .gateway_no_cold_route_covered
    );
}

#[test]
fn observed_feedback_marker_must_accompany_its_key() {
    let mut cases = load_memory_benchmark_fixture_dir(fixture_root()).unwrap();
    for fixture in &mut cases {
        let markers = &mut fixture.semantic_contract.observed_markers;
        markers.retain(|s| s != "SoulFeedbackReport");
        if fixture.fixture_id == "soul-regression-compact-baseline" {
            markers.push("SoulFeedbackReport".into());
        }
    }
    let report = run_memory_benchmark_wall(&cases);
    assert!(!report.soul_kernel_judge.feedback_report_covered);
}

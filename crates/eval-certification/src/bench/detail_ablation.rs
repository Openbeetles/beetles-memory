use super::*;

pub(super) fn accumulate_p7_ablation(
    aggregate: &mut P7DetailAggregate,
    row: &serde_json::Value,
    expected: &P7ExpectedQuestionIdentity,
) -> Result<()> {
    let report = row
        .get("ablation_report")
        .ok_or_else(|| p7_provenance_error("detail ablation report missing"))?;
    if p7_required_str(report, "method", "ablation method missing")? != P7_ABLATION_METHOD {
        return Err(p7_provenance_error("unexpected ablation method"));
    }
    let required_slices = p7_row_string_array(report, "required_slices")?;
    let expected_slice_set = P7_REQUIRED_ABLATION_SLICES
        .into_iter()
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
    let required_slice_set = required_slices.iter().cloned().collect::<BTreeSet<_>>();
    if required_slices.len() != P7_REQUIRED_ABLATION_SLICES.len()
        || required_slice_set != expected_slice_set
    {
        return Err(p7_provenance_error(
            "ablation required slices are not the exact P7 set",
        ));
    }
    let slices = report
        .get("slices")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| p7_provenance_error("detail ablation slices missing"))?;
    if slices.len() != P7_REQUIRED_ABLATION_SLICES.len() {
        return Err(p7_provenance_error(
            "ablation slice count does not match the P7 contract",
        ));
    }
    let mut actual_slice_set = BTreeSet::new();
    for slice in slices {
        let name = p7_required_str(slice, "name", "ablation slice name missing")?;
        if !actual_slice_set.insert(name.to_string()) || !expected_slice_set.contains(name) {
            return Err(p7_provenance_error(
                "ablation slices are duplicated or outside the P7 contract",
            ));
        }
        if p7_required_bool(slice, "feature_enabled", "ablation feature state missing")?
            || !p7_required_bool(
                slice,
                "report_available",
                "ablation report availability missing",
            )?
        {
            return Err(p7_provenance_error(
                "ablation slice is not a complete disabled off-run",
            ));
        }
        if !p7_required_bool(
            slice,
            "candidate_boundary_proven",
            "ablation candidate boundary proof missing",
        )? {
            return Err(p7_provenance_error(
                "ablation candidate boundary is not proven",
            ));
        }
    }
    if actual_slice_set != expected_slice_set {
        return Err(p7_provenance_error(
            "ablation slices are not the exact P7 set",
        ));
    }
    let diagnostics = &mut aggregate.facet_ablation;
    diagnostics.questions_with_ablation_report += 1;
    p7_increment(&mut diagnostics.method_counts, P7_ABLATION_METHOD, 1);
    let claimed_report_contribution = p7_required_bool(
        report,
        "delivery_contribution_proven",
        "ablation contribution flag missing",
    )?;
    let claimed_report_render_growth =
        p7_required_usize(report, "render_growth", "ablation render growth missing")?;
    for required in required_slices {
        p7_increment(&mut diagnostics.required_slice_counts, &required, 1);
    }
    for reason in p7_row_string_array(report, "blocked_reasons")? {
        p7_increment(&mut diagnostics.blocked_reason_counts, &reason, 1);
    }
    let gold_groups = p7_canonical_groups(&expected.gold_sources);
    let evidence_index = p7_authoritative_evidence_index(
        row.get("evidence_ref_index")
            .ok_or_else(|| p7_provenance_error("SDK safe evidence index missing"))?,
    )?;
    let evidence_by_candidate = p7_candidate_evidence_map(&evidence_index);
    let baseline_selected_owner =
        p7_candidate_evidence_map(&p7_stage_candidates(row, "eval_selected")?);
    let baseline_rendered_owner =
        p7_candidate_evidence_map(&p7_stage_candidates(row, "eval_rendered")?);
    let mut computed_report_contribution = false;
    let mut computed_report_render_growth = 0_usize;
    for slice in slices {
        let name = p7_required_str(slice, "name", "ablation slice name missing")?;
        let report_available = p7_required_bool(
            slice,
            "report_available",
            "ablation report availability missing",
        )?;
        if report_available {
            p7_increment(&mut diagnostics.report_available_slice_counts, name, 1);
        }
        let baseline_selected = p7_ablation_candidates(slice, "baseline_selected_candidates")?;
        let off_selected = p7_ablation_candidates(slice, "off_run_selected_candidates")?;
        let baseline_rendered = p7_ablation_candidates(slice, "baseline_rendered_candidates")?;
        let off_rendered = p7_ablation_candidates(slice, "off_run_rendered_candidates")?;
        if p7_candidate_evidence_map(&baseline_selected) != baseline_selected_owner
            || p7_candidate_evidence_map(&baseline_rendered) != baseline_rendered_owner
        {
            return Err(p7_provenance_error(
                "ablation baseline candidates differ from raw SDK stage candidates",
            ));
        }
        p7_require_full_candidate_bindings(&evidence_by_candidate, &off_selected)?;
        p7_require_rendered_candidate_bindings(
            &evidence_by_candidate,
            &p7_candidate_evidence_map(&baseline_selected),
            &baseline_rendered,
        )?;
        p7_require_rendered_candidate_bindings(
            &evidence_by_candidate,
            &p7_candidate_evidence_map(&off_selected),
            &off_rendered,
        )?;
        for (field, candidates) in [
            ("baseline_selected_candidate_ids", &baseline_selected),
            ("off_run_selected_candidate_ids", &off_selected),
            ("baseline_rendered_candidate_ids", &baseline_rendered),
            ("off_run_rendered_candidate_ids", &off_rendered),
        ] {
            let claimed_ids = p7_row_string_array(slice, field)?;
            let candidate_ids = candidates
                .iter()
                .map(|candidate| candidate.candidate_id.clone())
                .collect::<Vec<_>>();
            if claimed_ids != candidate_ids {
                return Err(p7_provenance_error(
                    "SDK ablation candidate identity claim differs from candidate-bound report",
                ));
            }
        }
        for (field, candidates) in [
            ("baseline_selected_evidence_refs", &baseline_selected),
            ("off_run_selected_evidence_refs", &off_selected),
            ("baseline_rendered_evidence_refs", &baseline_rendered),
            ("off_run_rendered_evidence_refs", &off_rendered),
        ] {
            let claims = p7_row_string_array(slice, field)?;
            if claims
                .iter()
                .any(|group| group != &bm_core::memory::canonical_recall_evidence_group(group))
                || p7_canonical_groups(&claims)
                    != p7_candidate_evidence_groups(candidates)
                        .into_iter()
                        .collect()
            {
                return Err(p7_provenance_error(
                    "ablation flat evidence claim differs from candidate-bound report",
                ));
            }
        }
        if baseline_selected.len()
            != p7_required_usize(
                slice,
                "baseline_selected_candidate_count",
                "ablation baseline selected candidate count missing",
            )?
            || off_selected.len()
                != p7_required_usize(
                    slice,
                    "off_run_selected_candidate_count",
                    "ablation off-run selected candidate count missing",
                )?
            || baseline_rendered.len()
                != p7_required_usize(
                    slice,
                    "baseline_rendered_candidate_count",
                    "ablation baseline rendered candidate count missing",
                )?
            || off_rendered.len()
                != p7_required_usize(
                    slice,
                    "off_run_rendered_candidate_count",
                    "ablation off-run rendered candidate count missing",
                )?
        {
            return Err(p7_provenance_error(
                "ablation candidate counts differ from candidate-bound reports",
            ));
        }
        let delivery_affected_candidate_ids = p7_affected_ablation_candidate_ids(
            &baseline_selected,
            &off_selected,
            &baseline_rendered,
            &off_rendered,
        );
        let claimed_affected_ids = p7_row_string_array(slice, "delivery_affected_candidate_ids")?
            .into_iter()
            .collect::<BTreeSet<_>>();
        if claimed_affected_ids != delivery_affected_candidate_ids
            || p7_required_usize(
                slice,
                "delivery_affected_candidate_count",
                "ablation affected count missing",
            )? != delivery_affected_candidate_ids.len()
        {
            return Err(p7_provenance_error(
                "ablation affected candidate claim differs from candidate-bound reports",
            ));
        }
        let sdk_delivery_affected_candidate_count_claim = p7_required_usize(
            slice,
            "sdk_delivery_affected_candidate_count_claim",
            "SDK ablation affected candidate count claim missing",
        )?;
        if sdk_delivery_affected_candidate_count_claim != delivery_affected_candidate_ids.len() {
            return Err(p7_provenance_error(
                "SDK ablation affected candidate count differs from candidate-bound facts",
            ));
        }
        diagnostics.delivery_affected_candidate_occurrences = diagnostics
            .delivery_affected_candidate_occurrences
            .saturating_add(delivery_affected_candidate_ids.len());
        let baseline_selected_matches =
            p7_match_gold_groups(&expected.gold_sources, &baseline_selected);
        let off_selected_matches = p7_match_gold_groups(&expected.gold_sources, &off_selected);
        let baseline_rendered_matches =
            p7_match_gold_groups(&expected.gold_sources, &baseline_rendered);
        let off_rendered_matches = p7_match_gold_groups(&expected.gold_sources, &off_rendered);
        let selected_delta =
            baseline_selected_matches.len() as i64 - off_selected_matches.len() as i64;
        let rendered_delta =
            baseline_rendered_matches.len() as i64 - off_rendered_matches.len() as i64;
        let selected_all_hit_lost = !gold_groups.is_empty()
            && baseline_selected_matches.len() == gold_groups.len()
            && off_selected_matches.len() != gold_groups.len();
        let rendered_all_hit_lost = !gold_groups.is_empty()
            && baseline_rendered_matches.len() == gold_groups.len()
            && off_rendered_matches.len() != gold_groups.len();
        if p7_required_i64(
            slice,
            "selected_evidence_hit_delta",
            "ablation selected hit delta missing",
        )? != selected_delta
            || p7_required_bool(
                slice,
                "selected_all_hit_lost",
                "ablation selected all-hit flag missing",
            )? != selected_all_hit_lost
            || p7_required_i64(
                slice,
                "rendered_evidence_hit_delta",
                "ablation rendered hit delta missing",
            )? != rendered_delta
            || p7_required_bool(
                slice,
                "rendered_all_hit_lost",
                "ablation rendered all-hit flag missing",
            )? != rendered_all_hit_lost
        {
            return Err(p7_provenance_error(
                "ablation evidence facts do not match canonical exact refs",
            ));
        }

        let expanded_candidate_delta = p7_signed_usize_delta(
            p7_required_usize(
                slice,
                "baseline_expanded_candidate_count",
                "ablation baseline expanded candidate count missing",
            )?,
            p7_required_usize(
                slice,
                "off_run_expanded_candidate_count",
                "ablation off-run expanded candidate count missing",
            )?,
        )?;
        let selected_candidate_delta = p7_signed_usize_delta(
            p7_required_usize(
                slice,
                "baseline_selected_candidate_count",
                "ablation baseline selected candidate count missing",
            )?,
            p7_required_usize(
                slice,
                "off_run_selected_candidate_count",
                "ablation off-run selected candidate count missing",
            )?,
        )?;
        let rendered_candidate_delta = p7_signed_usize_delta(
            p7_required_usize(
                slice,
                "baseline_rendered_candidate_count",
                "ablation baseline rendered candidate count missing",
            )?,
            p7_required_usize(
                slice,
                "off_run_rendered_candidate_count",
                "ablation off-run rendered candidate count missing",
            )?,
        )?;
        let rendered_char_delta = p7_signed_usize_delta(
            p7_required_usize(
                slice,
                "baseline_rendered_chars",
                "ablation baseline rendered chars missing",
            )?,
            p7_required_usize(
                slice,
                "off_run_rendered_chars",
                "ablation off-run rendered chars missing",
            )?,
        )?;
        let render_growth = p7_required_usize(
            slice,
            "baseline_render_growth",
            "ablation baseline render growth missing",
        )?
        .max(p7_required_usize(
            slice,
            "off_run_render_growth",
            "ablation off-run render growth missing",
        )?);
        for (field, expected_delta) in [
            ("expanded_candidate_delta", expanded_candidate_delta),
            ("selected_candidate_delta", selected_candidate_delta),
            ("rendered_candidate_delta", rendered_candidate_delta),
            ("rendered_char_delta", rendered_char_delta),
        ] {
            if p7_required_i64(slice, field, "ablation numeric delta missing")? != expected_delta {
                return Err(p7_provenance_error(
                    "ablation numeric delta does not match raw facts",
                ));
            }
        }
        if p7_required_usize(
            slice,
            "render_growth",
            "ablation slice render growth missing",
        )? != render_growth
        {
            return Err(p7_provenance_error(
                "ablation render growth does not match raw facts",
            ));
        }
        let slice_blocked_reasons = p7_row_string_array(slice, "blocked_reasons")?;
        let delivery_contribution_proven = report_available
            && slice_blocked_reasons.is_empty()
            && (selected_delta > 0
                || rendered_delta > 0
                || selected_all_hit_lost
                || rendered_all_hit_lost);
        if p7_required_bool(
            slice,
            "delivery_contribution_proven",
            "ablation contribution proof missing",
        )? != delivery_contribution_proven
        {
            return Err(p7_provenance_error(
                "ablation contribution proof does not match raw evidence facts",
            ));
        }
        if delivery_contribution_proven {
            computed_report_contribution = true;
            p7_increment(
                &mut diagnostics.delivery_contribution_proven_slice_counts,
                name,
                1,
            );
        }
        computed_report_render_growth = computed_report_render_growth
            .checked_add(render_growth)
            .ok_or_else(|| p7_provenance_error("ablation render growth overflow"))?;

        p7_increment_i64(
            &mut diagnostics.selected_evidence_hit_delta,
            name,
            selected_delta,
        );
        p7_increment_i64(
            &mut diagnostics.rendered_evidence_hit_delta,
            name,
            rendered_delta,
        );
        if selected_all_hit_lost {
            p7_increment(&mut diagnostics.selected_all_hit_loss_count, name, 1);
            if name == "evidence_family_rotation_off" {
                p7_increment(
                    &mut diagnostics.evidence_family_rotation_selected_all_hit_loss_count,
                    name,
                    1,
                );
            }
        }
        if rendered_all_hit_lost {
            p7_increment(&mut diagnostics.rendered_all_hit_loss_count, name, 1);
        }
        p7_increment_i64(
            &mut diagnostics.expanded_candidate_delta,
            name,
            expanded_candidate_delta,
        );
        p7_increment_i64(
            &mut diagnostics.selected_candidate_delta,
            name,
            selected_candidate_delta,
        );
        p7_increment_i64(
            &mut diagnostics.rendered_candidate_delta,
            name,
            rendered_candidate_delta,
        );
        p7_increment_i64(
            &mut diagnostics.rendered_char_delta,
            name,
            rendered_char_delta,
        );
        for reason in slice_blocked_reasons {
            p7_increment(&mut diagnostics.blocked_reason_counts, &reason, 1);
        }
    }
    if claimed_report_contribution != computed_report_contribution
        || claimed_report_render_growth != computed_report_render_growth
    {
        return Err(p7_provenance_error(
            "ablation report aggregate does not match recomputed slices",
        ));
    }
    diagnostics.delivery_contribution_proven_questions += usize::from(computed_report_contribution);
    diagnostics.render_growth = diagnostics
        .render_growth
        .checked_add(computed_report_render_growth)
        .ok_or_else(|| p7_provenance_error("ablation aggregate render growth overflow"))?;
    Ok(())
}

pub(super) fn accumulate_p7_loss(
    aggregate: &mut P7DetailAggregate,
    row: &serde_json::Value,
    expected: &P7ExpectedQuestionIdentity,
) -> Result<()> {
    let ledger = row
        .get("p7_loss_ledger")
        .ok_or_else(|| p7_provenance_error("detail P7 loss ledger missing"))?;
    let claimed_expanded = p7_required_array(
        ledger,
        "expanded_hit_selected_miss",
        "expanded-selected loss entries missing",
    )?;
    let claimed_eval_rendered = p7_required_array(
        ledger,
        "selected_hit_rendered_miss",
        "selected-rendered loss entries missing",
    )?;
    let gold_groups = p7_canonical_groups(&expected.gold_sources);
    let expanded_groups = p7_matched_gold_group_set(
        &expected.gold_sources,
        &p7_stage_candidates(row, "expanded")?,
    );
    let selected_groups = p7_matched_gold_group_set(
        &expected.gold_sources,
        &p7_stage_candidates(row, "eval_selected")?,
    );
    let eval_rendered_groups = p7_matched_gold_group_set(
        &expected.gold_sources,
        &p7_stage_candidates(row, "eval_rendered")?,
    );
    let projection_selected_groups = p7_matched_gold_group_set(
        &expected.gold_sources,
        &p7_stage_candidates(row, "projection_selected")?,
    );
    let final_rendered_groups = p7_matched_gold_group_set(
        &expected.gold_sources,
        &p7_stage_candidates(row, "final_rendered")?,
    );
    let expanded_selected_loss =
        p7_stage_loss_groups(&gold_groups, &expanded_groups, &selected_groups);
    let eval_selected_rendered_loss =
        p7_stage_loss_groups(&gold_groups, &selected_groups, &eval_rendered_groups);
    let eval_selected_projection_selected_loss =
        p7_stage_loss_groups(&gold_groups, &selected_groups, &projection_selected_groups);
    let final_selected_rendered_loss = p7_stage_loss_groups(
        &gold_groups,
        &projection_selected_groups,
        &final_rendered_groups,
    );
    if p7_loss_entry_groups(claimed_expanded)? != expanded_selected_loss
        || p7_loss_entry_groups(claimed_eval_rendered)? != eval_selected_rendered_loss
    {
        return Err(p7_provenance_error(
            "SDK loss ledger does not match independently recomputed eval stages",
        ));
    }
    let expanded_candidates = p7_stage_candidates(row, "expanded")?;
    let reranked_candidates = p7_stage_candidates(row, "reranked")?;
    let selected_candidates = p7_stage_candidates(row, "eval_selected")?;
    let rendered_candidates = p7_stage_candidates(row, "eval_rendered")?;
    let eval_delivery = row
        .get("eval_delivery_report")
        .ok_or_else(|| p7_provenance_error("eval delivery report missing"))?;
    validate_p7_loss_entries(
        claimed_expanded,
        &expanded_selected_loss,
        &expanded_candidates,
        &reranked_candidates,
        &selected_candidates,
        &rendered_candidates,
        eval_delivery,
    )?;
    validate_p7_loss_entries(
        claimed_eval_rendered,
        &eval_selected_rendered_loss,
        &expanded_candidates,
        &reranked_candidates,
        &selected_candidates,
        &rendered_candidates,
        eval_delivery,
    )?;
    let diagnostics = &mut aggregate.p7_loss_ledger;
    diagnostics.questions_with_loss_ledger += 1;
    diagnostics.expanded_hit_selected_miss_questions +=
        usize::from(!expanded_selected_loss.is_empty());
    diagnostics.eval_selected_hit_rendered_miss_questions +=
        usize::from(!eval_selected_rendered_loss.is_empty());
    diagnostics.eval_selected_hit_projection_selected_miss_questions +=
        usize::from(!eval_selected_projection_selected_loss.is_empty());
    diagnostics.selected_hit_final_rendered_miss_questions +=
        usize::from(!final_selected_rendered_loss.is_empty());
    diagnostics.expanded_hit_selected_miss_evidence = diagnostics
        .expanded_hit_selected_miss_evidence
        .saturating_add(expanded_selected_loss.len());
    diagnostics.eval_selected_hit_rendered_miss_evidence = diagnostics
        .eval_selected_hit_rendered_miss_evidence
        .saturating_add(eval_selected_rendered_loss.len());
    diagnostics.eval_selected_hit_projection_selected_miss_evidence = diagnostics
        .eval_selected_hit_projection_selected_miss_evidence
        .saturating_add(eval_selected_projection_selected_loss.len());
    diagnostics.selected_hit_final_rendered_miss_evidence = diagnostics
        .selected_hit_final_rendered_miss_evidence
        .saturating_add(final_selected_rendered_loss.len());
    diagnostics.eval_truncated_count =
        diagnostics
            .eval_truncated_count
            .saturating_add(p7_required_usize(
                ledger,
                "truncated_count",
                "P7 loss truncation count missing",
            )?);
    for reason in p7_row_string_array(ledger, "blocked_reasons")? {
        p7_increment(&mut diagnostics.eval_blocked_reason_counts, &reason, 1);
    }
    Ok(())
}

pub(super) fn accumulate_p7_production_delivery(
    aggregate: &mut P7DetailAggregate,
    row: &serde_json::Value,
) -> Result<()> {
    let eval_delivery = row
        .get("eval_delivery_report")
        .ok_or_else(|| p7_provenance_error("eval delivery report missing"))?;
    let final_delivery = row
        .get("final_projection_delivery_report")
        .ok_or_else(|| p7_provenance_error("final projection delivery report missing"))?;
    let privacy = row
        .get("privacy_report")
        .ok_or_else(|| p7_provenance_error("detail privacy report missing"))?;
    let diagnostics = &mut aggregate.p7_production_delivery;
    diagnostics.questions_with_delivery_report += 1;

    let eval_selected = p7_stage_candidates(row, "eval_selected")?
        .into_iter()
        .map(|candidate| candidate.candidate_id)
        .collect::<BTreeSet<_>>();
    let delivery_selected = p7_row_string_array(eval_delivery, "selected_candidate_ids")?
        .into_iter()
        .collect::<BTreeSet<_>>();
    diagnostics.eval_selected_matches_delivery_questions +=
        usize::from(eval_selected == delivery_selected);
    diagnostics.projection_selected_sources_proven_questions += usize::from(
        p7_candidate_evidence_map(&p7_stage_candidates(row, "projection_selected")?)
            == p7_candidate_evidence_map(&p7_selected_candidates_from_delivery(final_delivery)?),
    );
    let eval_rendered = p7_stage_candidates(row, "eval_rendered")?
        .into_iter()
        .map(|candidate| candidate.candidate_id)
        .collect::<BTreeSet<_>>();
    let delivery_rendered = p7_delivery_candidate_ids(eval_delivery)?
        .into_iter()
        .collect::<BTreeSet<_>>();
    diagnostics.eval_rendered_matches_delivery_questions +=
        usize::from(eval_rendered == delivery_rendered);

    let projection_proven = p7_required_bool(
        row,
        "projection_delivery_proven",
        "projection delivery proof flag missing",
    )?;
    let sdk_manifest = row
        .get("sdk_projection_delivery_manifest")
        .ok_or_else(|| p7_provenance_error("SDK projection delivery manifest missing"))?;
    validate_p7_sdk_projection_delivery_manifest(sdk_manifest, final_delivery)?;
    validate_p7_runner_projection_digest_observation(
        row.get("runner_projection_digest_observation")
            .ok_or_else(|| p7_provenance_error("runner projection digest observation missing"))?,
        sdk_manifest,
    )?;
    if !projection_proven {
        return Err(p7_provenance_error(
            "runner projection delivery flag contradicts the SDK manifest",
        ));
    }
    diagnostics.projection_delivery_proof_questions += 1;
    let integrity = row
        .get("final_projection_integrity")
        .ok_or_else(|| p7_provenance_error("final projection integrity missing"))?;
    let checked_surfaces = p7_row_string_array(integrity, "checked_surfaces")?;
    let checked_surface_set = checked_surfaces.iter().cloned().collect::<BTreeSet<_>>();
    let expected_surfaces = [
        "prompt",
        "ui_api",
        "operator_raw",
        "gateway_raw_audit",
        "shared_fact_surface",
    ]
    .into_iter()
    .map(str::to_string)
    .collect::<BTreeSet<_>>();
    let surface_reports = p7_required_array(
        integrity,
        "surface_reports",
        "final projection surface reports missing",
    )?;
    let mut reported_surfaces = BTreeSet::new();
    let mut recomputed_violation_count = 0_usize;
    for report in surface_reports {
        let surface = p7_required_str(
            report,
            "surface",
            "final projection integrity surface name missing",
        )?;
        if !reported_surfaces.insert(surface.to_string()) {
            return Err(p7_provenance_error(
                "final projection integrity surface is duplicated",
            ));
        }
        let protected_exact_echo_count = p7_required_usize(
            report,
            "protected_exact_echo_count",
            "surface protected exact echo count missing",
        )?;
        let forbidden_marker_count = p7_required_usize(
            report,
            "forbidden_marker_count",
            "surface forbidden marker count missing",
        )?;
        let violation_count =
            p7_required_usize(report, "violation_count", "surface violation count missing")?;
        let recomputed_surface_violations = protected_exact_echo_count
            .checked_add(forbidden_marker_count)
            .ok_or_else(|| p7_provenance_error("surface violation count overflow"))?;
        if violation_count != recomputed_surface_violations
            || p7_required_bool(report, "passed", "surface integrity pass flag missing")?
                != (violation_count == 0)
        {
            return Err(p7_provenance_error(
                "surface integrity facts are internally inconsistent",
            ));
        }
        recomputed_violation_count = recomputed_violation_count
            .checked_add(violation_count)
            .ok_or_else(|| p7_provenance_error("top-level violation count overflow"))?;
    }
    if checked_surfaces.len() != checked_surface_set.len()
        || checked_surface_set != expected_surfaces
        || surface_reports.len() != expected_surfaces.len()
        || reported_surfaces != expected_surfaces
    {
        return Err(p7_provenance_error(
            "final projection integrity surfaces do not match the SDK contract",
        ));
    }
    let integrity_passed = p7_required_bool(
        integrity,
        "passed",
        "final projection integrity pass flag missing",
    )?;
    let raw_private_violation_count = p7_required_usize(
        integrity,
        "raw_private_violation_count",
        "final projection raw private violation count missing",
    )?;
    if raw_private_violation_count != recomputed_violation_count
        || integrity_passed != (recomputed_violation_count == 0)
    {
        return Err(p7_provenance_error(
            "final projection integrity aggregate contradicts surface reports",
        ));
    }
    diagnostics.final_projection_integrity_questions += 1;
    diagnostics.final_projection_integrity_passed_questions += usize::from(integrity_passed);
    diagnostics.final_projection_raw_private_violation_count = diagnostics
        .final_projection_raw_private_violation_count
        .saturating_add(raw_private_violation_count);
    diagnostics.final_projection_blocked_source_count = diagnostics
        .final_projection_blocked_source_count
        .saturating_add(p7_required_usize(
            integrity,
            "blocked_source_count",
            "final projection blocked source count missing",
        )?);
    diagnostics.final_projection_redacted_source_count = diagnostics
        .final_projection_redacted_source_count
        .saturating_add(p7_required_usize(
            integrity,
            "redacted_source_count",
            "final projection redacted source count missing",
        )?);
    if !integrity_passed {
        p7_increment(
            &mut diagnostics.blocked_reason_counts,
            "final_projection_private_disclosure_integrity_failed",
            1,
        );
    }
    p7_increment(
        &mut diagnostics.schema_version_counts,
        &p7_required_usize(
            final_delivery,
            "schema_version",
            "final delivery schema version missing",
        )?
        .to_string(),
        1,
    );
    diagnostics.render_growth = diagnostics.render_growth.saturating_add(p7_required_usize(
        final_delivery,
        "render_growth",
        "final delivery render growth missing",
    )?);

    let private_raw = p7_required_usize(
        privacy,
        "private_raw_candidate_count",
        "privacy private raw count missing",
    )?;
    let privacy_passed = p7_required_bool(privacy, "passed", "privacy pass flag missing")?;
    let privacy_failures = p7_row_string_array(privacy, "failures")?;
    if privacy_passed != (private_raw == 0 && privacy_failures.is_empty()) {
        return Err(p7_provenance_error(
            "privacy pass flag contradicts validator failures or private raw candidates",
        ));
    }
    diagnostics.raw_soul_private_material_count = diagnostics
        .raw_soul_private_material_count
        .saturating_add(private_raw);
    if !privacy_passed {
        diagnostics.privacy_leak_count += 1;
    }
    for failure in privacy_failures {
        if failure.contains("cross_subject") {
            diagnostics.cross_subject_leak_count += 1;
        }
        if failure.contains("raw_soul_private") {
            diagnostics.raw_soul_private_material_count += 1;
        }
    }
    for capsule in p7_required_array(
        final_delivery,
        "rendered_capsules",
        "final rendered capsules missing",
    )? {
        validate_p7_safe_source_locator_view(
            capsule
                .get("source_locator_view")
                .ok_or_else(|| p7_provenance_error("capsule source locator view missing"))?,
        )?;
        let redaction = p7_required_str(
            capsule,
            "redaction_state",
            "capsule redaction state missing",
        )?;
        let shared_fact_surface_allowed = p7_required_bool(
            capsule,
            "shared_fact_surface_allowed",
            "capsule shared fact surface eligibility missing",
        )?;
        let evidence_views = p7_required_array(
            capsule,
            "evidence_ref_views",
            "capsule evidence ref views missing",
        )?;
        let mut safe_references = Vec::new();
        for view in evidence_views {
            if let Some(reference) = validate_p7_safe_evidence_ref_view(view)? {
                safe_references.push(reference);
            }
        }
        let visible_references = p7_row_string_array(capsule, "visible_evidence_refs")?;
        let safe_groups = p7_canonical_groups(&safe_references);
        let visible_groups = p7_canonical_groups(&visible_references);
        if safe_references.len() != safe_groups.len()
            || visible_references.len() != visible_groups.len()
            || safe_groups != visible_groups
        {
            return Err(p7_provenance_error(
                "capsule visible evidence refs differ from safe locator views",
            ));
        }
        if matches!(
            redaction,
            "private_garden" | "soul_private" | "operator_diagnostic"
        ) || (shared_fact_surface_allowed && redaction != "public_runtime")
        {
            diagnostics.privacy_leak_count += 1;
        }
    }
    for failure in p7_row_string_array(final_delivery, "integrity_failures")? {
        p7_increment(&mut diagnostics.blocked_reason_counts, &failure, 1);
    }
    for reason in p7_row_string_array(final_delivery, "delivery_drop_reasons")? {
        p7_increment(&mut diagnostics.delivery_drop_reason_counts, &reason, 1);
    }
    Ok(())
}

pub(super) fn parse_p7_safe_locator_view(view: &serde_json::Value) -> Result<P7SafeLocatorView> {
    serde_json::from_value::<P7SafeLocatorView>(view.clone()).map_err(|source| Error::Other {
        source: Box::new(source),
        stage: "p7_provenance_parse_safe_locator_view",
    })
}

pub(super) fn validate_p7_safe_source_locator_view(
    view: &serde_json::Value,
) -> Result<Option<String>> {
    let typed = parse_p7_safe_locator_view(view)?;
    validate_p7_safe_locator_reason(&typed)?;
    match typed.visibility {
        P7SafeLocatorVisibility::GovernedOpaque => {
            let reference = typed.reference.0.ok_or_else(|| {
                p7_provenance_error("opaque capsule source locator reference missing")
            })?;
            let physical_key = reference
                .strip_prefix("opaque:governed-source:")
                .ok_or_else(|| p7_provenance_error("capsule source locator is not scoped"))?;
            if !valid_p7_scoped_governed_source_key(physical_key) {
                return Err(p7_provenance_error(
                    "capsule source locator governed key is invalid",
                ));
            }
            Ok(Some(reference))
        }
        P7SafeLocatorVisibility::Redacted => validate_p7_redacted_locator(typed),
    }
}

pub(super) fn validate_p7_safe_evidence_ref_view(
    view: &serde_json::Value,
) -> Result<Option<String>> {
    let typed = parse_p7_safe_locator_view(view)?;
    validate_p7_safe_locator_reason(&typed)?;
    match typed.visibility {
        P7SafeLocatorVisibility::GovernedOpaque => {
            let reference = typed
                .reference
                .0
                .ok_or_else(|| p7_provenance_error("opaque capsule evidence reference missing"))?;
            let digest = reference
                .strip_prefix("opaque:evidence:")
                .ok_or_else(|| p7_provenance_error("capsule evidence reference is not opaque"))?;
            if !valid_p7_hex_digest(digest) {
                return Err(p7_provenance_error(
                    "capsule evidence reference opaque digest is invalid",
                ));
            }
            Ok(Some(reference))
        }
        P7SafeLocatorVisibility::Redacted => validate_p7_redacted_locator(typed),
    }
}

pub(super) fn validate_p7_safe_locator_reason(typed: &P7SafeLocatorView) -> Result<()> {
    if typed.reason.trim().is_empty() {
        return Err(p7_provenance_error(
            "capsule source locator reason is empty",
        ));
    }
    Ok(())
}

pub(super) fn validate_p7_redacted_locator(typed: P7SafeLocatorView) -> Result<Option<String>> {
    if typed.reference.0.is_some() {
        return Err(p7_provenance_error(
            "redacted capsule source locator exposed a reference",
        ));
    }
    Ok(None)
}

pub(super) fn valid_p7_scoped_governed_source_key(physical_key: &str) -> bool {
    let Some(rest) = physical_key.strip_prefix("scope:") else {
        return false;
    };
    let Some((scope_digest, suffix)) = rest.split_once(':') else {
        return false;
    };
    if !valid_p7_hex_digest(scope_digest) {
        return false;
    }
    if suffix == "evidence_source_ref" {
        return true;
    }
    let Some(owner_digest) = suffix.strip_prefix("owner:") else {
        return false;
    };
    valid_p7_hex_digest(owner_digest)
}

pub(super) fn valid_p7_hex_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn validate_p7_sdk_projection_delivery_manifest(
    manifest: &serde_json::Value,
    final_delivery: &serde_json::Value,
) -> Result<()> {
    let object = manifest
        .as_object()
        .ok_or_else(|| p7_provenance_error("SDK projection delivery manifest is not an object"))?;
    let expected_fields = [
        "schema_version",
        "system_memory_block_sha256",
        "capsule_entries",
        "governed_block_entries",
        "prompt_visible_entries",
        "deterministic_envelope_sha256",
        "exact_render_match",
        "candidate_receipts",
        "integrity_failures",
    ];
    if object.len() != expected_fields.len()
        || expected_fields
            .iter()
            .any(|field| !object.contains_key(*field))
    {
        return Err(p7_provenance_error(
            "SDK projection delivery manifest contains an unexpected or missing field",
        ));
    }
    if p7_required_usize(
        manifest,
        "schema_version",
        "projection manifest schema version missing",
    )? != usize::try_from(MEMORY_PROJECTION_DELIVERY_DIGEST_SCHEMA_VERSION).unwrap_or(usize::MAX)
    {
        return Err(p7_provenance_error(
            "SDK projection delivery manifest contract mismatch",
        ));
    }
    let capsule_entries = p7_projection_manifest_entry_set(
        manifest,
        "capsule_entries",
        "SDK delivery capsule manifest entries are duplicated",
    )?;
    let governed_entries = p7_projection_manifest_entry_set(
        manifest,
        "governed_block_entries",
        "SDK governed projection block manifest entries are duplicated",
    )?;
    let prompt_entries = p7_projection_manifest_entry_set(
        manifest,
        "prompt_visible_entries",
        "SDK final prompt manifest entries are duplicated",
    )?;
    let final_capsules = p7_required_array(
        final_delivery,
        "rendered_capsules",
        "final rendered capsules missing",
    )?;
    let final_candidate_ids = final_capsules
        .iter()
        .map(|capsule| {
            p7_required_str(
                capsule,
                "candidate_id",
                "final rendered capsule candidate id missing",
            )
            .map(str::to_string)
        })
        .collect::<Result<BTreeSet<_>>>()?;
    let manifest_candidate_ids = capsule_entries
        .iter()
        .map(|(_, candidate_id, _)| candidate_id.clone())
        .collect::<BTreeSet<_>>();
    if final_candidate_ids.len() != final_capsules.len()
        || manifest_candidate_ids.len() != capsule_entries.len()
        || manifest_candidate_ids != final_candidate_ids
        || capsule_entries != governed_entries
        || capsule_entries != prompt_entries
    {
        return Err(p7_provenance_error(
            "SDK projection delivery digest sets are not bidirectionally exact",
        ));
    }
    if !p7_required_bool(
        manifest,
        "exact_render_match",
        "SDK deterministic projection render proof missing",
    )? || !p7_row_string_array(manifest, "integrity_failures")?.is_empty()
    {
        return Err(p7_provenance_error(
            "SDK deterministic projection render integrity failed",
        ));
    }
    let receipt_entries = p7_projection_manifest_receipt_set(manifest)?;
    let receipt_candidate_ids = receipt_entries
        .iter()
        .map(|(_, candidate_id, _)| candidate_id.clone())
        .collect::<BTreeSet<_>>();
    let capsule_owner_candidates = capsule_entries
        .iter()
        .map(|(owner_token, candidate_id, _)| (owner_token.clone(), candidate_id.clone()))
        .collect::<BTreeSet<_>>();
    let receipt_owner_candidates = receipt_entries
        .iter()
        .map(|(owner_token, candidate_id, _)| (owner_token.clone(), candidate_id.clone()))
        .collect::<BTreeSet<_>>();
    if receipt_candidate_ids.len() != receipt_entries.len()
        || receipt_candidate_ids != final_candidate_ids
        || receipt_owner_candidates != capsule_owner_candidates
    {
        return Err(p7_provenance_error(
            "SDK projection renderer receipts are not bidirectionally exact",
        ));
    }
    let system_digest = p7_required_str(
        manifest,
        "system_memory_block_sha256",
        "system memory block digest missing",
    )?;
    let deterministic_digest = p7_required_str(
        manifest,
        "deterministic_envelope_sha256",
        "deterministic projection envelope digest missing",
    )?;
    if !is_sha256(system_digest) || !is_sha256(deterministic_digest) {
        return Err(p7_provenance_error(
            "SDK projection envelope digest is invalid",
        ));
    }
    Ok(())
}

pub(super) fn validate_p7_runner_projection_digest_observation(
    observation: &serde_json::Value,
    manifest: &serde_json::Value,
) -> Result<()> {
    let object = observation.as_object().ok_or_else(|| {
        p7_provenance_error("runner projection digest observation is not an object")
    })?;
    let expected_fields = [
        "schema_version",
        "system_memory_block_sha256",
        "runtime_envelope_sha256",
        "capsule_entries",
        "governed_block_entries",
        "prompt_visible_entries",
        "candidate_receipts",
    ];
    if object.len() != expected_fields.len()
        || expected_fields
            .iter()
            .any(|field| !object.contains_key(*field))
    {
        return Err(p7_provenance_error(
            "runner projection digest observation contains an unexpected or missing field",
        ));
    }
    if p7_required_str(
        observation,
        "schema_version",
        "runner projection digest observation schema missing",
    )? != P7_RUNNER_PROJECTION_DIGEST_OBSERVATION_SCHEMA_VERSION
    {
        return Err(p7_provenance_error(
            "runner projection digest observation schema mismatch",
        ));
    }

    let observed_capsules = p7_projection_observation_entry_set(observation, "capsule_entries")?;
    let observed_governed =
        p7_projection_observation_entry_set(observation, "governed_block_entries")?;
    let observed_prompt =
        p7_projection_observation_entry_set(observation, "prompt_visible_entries")?;
    let observed_receipts = p7_projection_observation_receipt_set(observation)?;
    let manifest_capsules = p7_projection_manifest_entry_set(
        manifest,
        "capsule_entries",
        "SDK delivery capsule manifest entries are duplicated",
    )?;
    let manifest_governed = p7_projection_manifest_entry_set(
        manifest,
        "governed_block_entries",
        "SDK governed projection block manifest entries are duplicated",
    )?;
    let manifest_prompt = p7_projection_manifest_entry_set(
        manifest,
        "prompt_visible_entries",
        "SDK final prompt manifest entries are duplicated",
    )?;
    let manifest_receipts = p7_projection_manifest_receipt_set(manifest)?;
    if observed_capsules != manifest_capsules
        || observed_governed != manifest_governed
        || observed_prompt != manifest_prompt
        || observed_receipts != manifest_receipts
    {
        return Err(p7_provenance_error(
            "runner content digest observation differs from the SDK projection manifest",
        ));
    }

    let observed_system = p7_required_str(
        observation,
        "system_memory_block_sha256",
        "runner system memory block digest missing",
    )?;
    let observed_envelope = p7_required_str(
        observation,
        "runtime_envelope_sha256",
        "runner runtime envelope digest missing",
    )?;
    let manifest_system = p7_required_str(
        manifest,
        "system_memory_block_sha256",
        "system memory block digest missing",
    )?;
    let manifest_envelope = p7_required_str(
        manifest,
        "deterministic_envelope_sha256",
        "deterministic projection envelope digest missing",
    )?;
    if !is_sha256(observed_system)
        || !is_sha256(observed_envelope)
        || observed_system != manifest_system
        || observed_envelope != manifest_envelope
    {
        return Err(p7_provenance_error(
            "runner system or envelope digest differs from the SDK projection manifest",
        ));
    }
    Ok(())
}

pub(super) fn p7_projection_observation_entry_set(
    observation: &serde_json::Value,
    field: &str,
) -> Result<BTreeSet<(String, String, String)>> {
    let entries = p7_required_array(
        observation,
        field,
        "runner projection digest entries missing",
    )?;
    let mut entry_set = BTreeSet::new();
    for entry in entries {
        let object = entry.as_object().ok_or_else(|| {
            p7_provenance_error("runner projection digest entry is not an object")
        })?;
        if object.len() != 3
            || !object.contains_key("owner_identity_token")
            || !object.contains_key("candidate_id")
            || !object.contains_key("content_sha256")
        {
            return Err(p7_provenance_error(
                "runner projection digest entry contains raw or unexpected data",
            ));
        }
        let candidate_id = p7_required_str(
            entry,
            "candidate_id",
            "runner projection digest candidate id missing",
        )?;
        let owner_identity_token = p7_projection_owner_identity_token(
            entry,
            "runner projection owner identity token missing or invalid",
        )?;
        let content_sha256 = p7_required_str(
            entry,
            "content_sha256",
            "runner projection content digest missing",
        )?;
        if !is_sha256(content_sha256)
            || !entry_set.insert((
                owner_identity_token.to_string(),
                candidate_id.to_string(),
                content_sha256.to_string(),
            ))
        {
            return Err(p7_provenance_error(
                "runner projection digest entries are invalid or duplicated",
            ));
        }
    }
    Ok(entry_set)
}

pub(super) fn p7_projection_observation_receipt_set(
    observation: &serde_json::Value,
) -> Result<BTreeSet<(String, String, String)>> {
    let entries = p7_required_array(
        observation,
        "candidate_receipts",
        "runner projection renderer receipts missing",
    )?;
    let mut entry_set = BTreeSet::new();
    for entry in entries {
        let object = entry.as_object().ok_or_else(|| {
            p7_provenance_error("runner projection renderer receipt is not an object")
        })?;
        if object.len() != 3
            || !object.contains_key("owner_identity_token")
            || !object.contains_key("candidate_id")
            || !object.contains_key("source_block_sha256")
        {
            return Err(p7_provenance_error(
                "runner projection renderer receipt contains raw or unexpected data",
            ));
        }
        let candidate_id = p7_required_str(
            entry,
            "candidate_id",
            "runner projection renderer receipt candidate id missing",
        )?;
        let owner_identity_token = p7_projection_owner_identity_token(
            entry,
            "runner projection renderer owner identity token missing or invalid",
        )?;
        let source_block_sha256 = p7_required_str(
            entry,
            "source_block_sha256",
            "runner projection renderer source block digest missing",
        )?;
        if !is_sha256(source_block_sha256)
            || !entry_set.insert((
                owner_identity_token.to_string(),
                candidate_id.to_string(),
                source_block_sha256.to_string(),
            ))
        {
            return Err(p7_provenance_error(
                "runner projection renderer receipts are invalid or duplicated",
            ));
        }
    }
    Ok(entry_set)
}

pub(super) fn p7_projection_manifest_receipt_set(
    manifest: &serde_json::Value,
) -> Result<BTreeSet<(String, String, String)>> {
    let entries = p7_required_array(
        manifest,
        "candidate_receipts",
        "SDK projection renderer receipts missing",
    )?;
    let mut entry_set = BTreeSet::new();
    for entry in entries {
        let object = entry.as_object().ok_or_else(|| {
            p7_provenance_error("SDK projection renderer receipt is not an object")
        })?;
        if object.len() != 3
            || !object.contains_key("owner_identity_token")
            || !object.contains_key("candidate_id")
            || !object.contains_key("source_block_sha256")
        {
            return Err(p7_provenance_error(
                "SDK projection renderer receipt contains raw or unexpected data",
            ));
        }
        let candidate_id = p7_required_str(
            entry,
            "candidate_id",
            "SDK projection renderer receipt candidate id missing",
        )?;
        let owner_identity_token = p7_projection_owner_identity_token(
            entry,
            "SDK projection renderer owner identity token missing or invalid",
        )?;
        let source_block_sha256 = p7_required_str(
            entry,
            "source_block_sha256",
            "SDK projection renderer source block digest missing",
        )?;
        if !is_sha256(source_block_sha256)
            || !entry_set.insert((
                owner_identity_token.to_string(),
                candidate_id.to_string(),
                source_block_sha256.to_string(),
            ))
        {
            return Err(p7_provenance_error(
                "SDK projection renderer receipts are invalid or duplicated",
            ));
        }
    }
    if entry_set.len() != entries.len() {
        return Err(p7_provenance_error(
            "SDK projection renderer receipts are invalid or duplicated",
        ));
    }
    Ok(entry_set)
}

pub(super) fn p7_projection_manifest_entry_set(
    manifest: &serde_json::Value,
    field: &str,
    duplicate_error: &'static str,
) -> Result<BTreeSet<(String, String, String)>> {
    let entries = p7_required_array(
        manifest,
        field,
        "SDK projection delivery manifest entries missing",
    )?;
    let mut entry_set = BTreeSet::new();
    for entry in entries {
        let object = entry.as_object().ok_or_else(|| {
            p7_provenance_error("SDK projection delivery manifest entry is not an object")
        })?;
        if object.len() != 3
            || !object.contains_key("owner_identity_token")
            || !object.contains_key("candidate_id")
            || !object.contains_key("content_sha256")
        {
            return Err(p7_provenance_error(
                "SDK projection delivery manifest entry contains raw or unexpected data",
            ));
        }
        let candidate_id = p7_required_str(
            entry,
            "candidate_id",
            "SDK projection delivery candidate id missing",
        )?;
        let owner_identity_token = p7_projection_owner_identity_token(
            entry,
            "SDK projection delivery owner identity token missing or invalid",
        )?;
        let content_sha256 = p7_required_str(
            entry,
            "content_sha256",
            "SDK projection delivery content digest missing",
        )?;
        if !is_sha256(content_sha256) {
            return Err(p7_provenance_error(
                "SDK projection delivery manifest contains an invalid content digest",
            ));
        }
        if !entry_set.insert((
            owner_identity_token.to_string(),
            candidate_id.to_string(),
            content_sha256.to_string(),
        )) {
            return Err(p7_provenance_error(duplicate_error));
        }
    }
    if entry_set.len() != entries.len() {
        return Err(p7_provenance_error(duplicate_error));
    }
    Ok(entry_set)
}

pub(super) fn p7_projection_owner_identity_token<'a>(
    entry: &'a serde_json::Value,
    error: &'static str,
) -> Result<&'a str> {
    let token = p7_required_str(entry, "owner_identity_token", error)?;
    let digest = token
        .strip_prefix(P7_PROJECTION_OWNER_IDENTITY_TOKEN_PREFIX)
        .ok_or_else(|| p7_provenance_error(error))?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(p7_provenance_error(error));
    }
    Ok(token)
}

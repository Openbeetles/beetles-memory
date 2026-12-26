use super::*;

pub(super) fn validate_p7_shard_against_detail(
    shard: &serde_json::Value,
    aggregate: &P7DetailAggregate,
) -> Result<()> {
    validate_p7_detail_metrics(shard, aggregate)
}

pub(super) fn validate_p7_summary_against_detail(
    summary: &W4ExternalNoisyBenchmarkSummary,
    aggregate: &P7DetailAggregate,
) -> Result<()> {
    let value = serde_json::to_value(summary).map_err(|source| Error::Other {
        source: Box::new(source),
        stage: "p7_provenance_serialize_verified_summary",
    })?;
    validate_p7_detail_metrics(&value, aggregate)
}

pub(super) fn validate_p7_detail_metrics(
    claimed: &serde_json::Value,
    aggregate: &P7DetailAggregate,
) -> Result<()> {
    let scalar_claims = [
        ("samples", aggregate.samples),
        ("questions", aggregate.questions),
        ("evidence_questions", aggregate.evidence_questions),
        ("any_evidence_hit", aggregate.any_evidence_hit),
        ("all_evidence_hit", aggregate.all_evidence_hit),
        ("write_errors", aggregate.write_errors),
        ("recall_errors", aggregate.recall_errors),
    ];
    for (field, expected) in scalar_claims {
        if claimed.get(field).and_then(serde_json::Value::as_u64) != Some(expected as u64) {
            return Err(p7_provenance_error(
                "summary scalar does not match detail recomputation",
            ));
        }
    }
    let recomputed = [
        (
            "stage_hit_counts",
            serde_json::to_value(&aggregate.stage_hit_counts),
        ),
        (
            "index_diagnostics",
            serde_json::to_value(&aggregate.index_diagnostics),
        ),
        (
            "w4_1_diagnostics",
            serde_json::to_value(&aggregate.w4_1_diagnostics),
        ),
        (
            "p7_loss_ledger",
            serde_json::to_value(&aggregate.p7_loss_ledger),
        ),
        (
            "p7_production_delivery",
            serde_json::to_value(&aggregate.p7_production_delivery),
        ),
    ];
    for (field, expected) in recomputed {
        let expected = expected.map_err(|source| Error::Other {
            source: Box::new(source),
            stage: "p7_provenance_serialize_recomputed_detail",
        })?;
        if claimed.get(field) != Some(&expected) {
            return Err(p7_provenance_error(
                "summary diagnostics do not match detail recomputation",
            ));
        }
    }
    Ok(())
}

pub(super) fn p7_rendered_sources_from_delivery(report: &serde_json::Value) -> Result<Vec<String>> {
    Ok(p7_candidate_evidence_groups(
        &p7_rendered_candidates_from_delivery(report)?,
    ))
}

pub(super) fn p7_rendered_candidates_from_delivery(
    report: &serde_json::Value,
) -> Result<Vec<P7CandidateEvidence>> {
    let mut candidates = Vec::new();
    let mut seen_candidate_ids = BTreeSet::new();
    for capsule in p7_required_array(
        report,
        "rendered_capsules",
        "final rendered capsules missing",
    )? {
        let candidate_id = p7_required_str(
            capsule,
            "candidate_id",
            "final rendered capsule candidate id missing",
        )?;
        if !seen_candidate_ids.insert(candidate_id.to_string()) {
            return Err(p7_provenance_error(
                "final rendered capsule candidate ids are duplicated",
            ));
        }
        candidates.push(P7CandidateEvidence {
            candidate_id: candidate_id.to_string(),
            canonical_evidence_groups: p7_canonical_groups(&p7_row_string_array(
                capsule,
                "canonical_evidence_groups",
            )?)
            .into_iter()
            .collect(),
        });
    }
    Ok(candidates)
}

pub(super) fn p7_candidate_evidence_groups(candidates: &[P7CandidateEvidence]) -> Vec<String> {
    let mut sources = Vec::new();
    let mut seen = BTreeSet::new();
    for candidate in candidates {
        for group in &candidate.canonical_evidence_groups {
            let group = bm_core::memory::canonical_recall_evidence_group(group);
            if !group.is_empty() && seen.insert(group.clone()) {
                sources.push(group);
            }
        }
    }
    sources
}

pub(super) fn p7_selected_sources_from_delivery(report: &serde_json::Value) -> Result<Vec<String>> {
    Ok(p7_candidate_evidence_groups(
        &p7_selected_candidates_from_delivery(report)?,
    ))
}

pub(super) fn p7_selected_candidates_from_delivery(
    report: &serde_json::Value,
) -> Result<Vec<P7CandidateEvidence>> {
    let selected_ids = p7_row_string_array(report, "selected_candidate_ids")?;
    let selected_id_set = selected_ids.iter().cloned().collect::<BTreeSet<_>>();
    if selected_id_set.len() != selected_ids.len() {
        return Err(p7_provenance_error(
            "final delivery selected candidate ids are not unique",
        ));
    }
    let mut decision_ids = BTreeSet::new();
    let mut candidates = Vec::new();
    for decision in p7_required_array(
        report,
        "selection_decisions",
        "final delivery selection decisions missing",
    )? {
        if !p7_required_bool(decision, "selected", "selection decision flag missing")? {
            continue;
        }
        let candidate_id = p7_required_str(
            decision,
            "candidate_id",
            "selection decision candidate id missing",
        )?;
        if !decision_ids.insert(candidate_id.to_string()) {
            return Err(p7_provenance_error(
                "final delivery selected decision ids are not unique",
            ));
        }
        candidates.push(P7CandidateEvidence {
            candidate_id: candidate_id.to_string(),
            canonical_evidence_groups: p7_canonical_groups(&p7_row_string_array(
                decision,
                "canonical_evidence_groups",
            )?)
            .into_iter()
            .collect(),
        });
    }
    if decision_ids != selected_id_set {
        return Err(p7_provenance_error(
            "final delivery selected ids do not match selected decisions",
        ));
    }
    Ok(candidates)
}

pub(super) fn p7_delivery_candidate_ids(report: &serde_json::Value) -> Result<Vec<String>> {
    p7_required_array(
        report,
        "rendered_capsules",
        "delivery rendered capsules missing",
    )?
    .iter()
    .map(|capsule| {
        p7_required_str(capsule, "candidate_id", "delivery candidate id missing")
            .map(str::to_string)
    })
    .collect()
}

pub(super) fn p7_required_str<'a>(
    value: &'a serde_json::Value,
    field: &str,
    message: &'static str,
) -> Result<&'a str> {
    value
        .get(field)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| p7_provenance_error(message))
}

pub(super) fn p7_optional_str<'a>(
    value: &'a serde_json::Value,
    field: &str,
    message: &'static str,
) -> Result<Option<&'a str>> {
    match value.get(field) {
        Some(value) if value.is_null() => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| p7_provenance_error(message)),
        None => Err(p7_provenance_error(message)),
    }
}

pub(super) fn p7_required_usize(
    value: &serde_json::Value,
    field: &str,
    message: &'static str,
) -> Result<usize> {
    value
        .get(field)
        .and_then(serde_json::Value::as_u64)
        .and_then(|number| usize::try_from(number).ok())
        .ok_or_else(|| p7_provenance_error(message))
}

pub(super) fn p7_required_i64(
    value: &serde_json::Value,
    field: &str,
    message: &'static str,
) -> Result<i64> {
    value
        .get(field)
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| p7_provenance_error(message))
}

pub(super) fn p7_signed_usize_delta(baseline: usize, off_run: usize) -> Result<i64> {
    let baseline = i128::try_from(baseline)
        .map_err(|_| p7_provenance_error("ablation baseline count exceeds signed range"))?;
    let off_run = i128::try_from(off_run)
        .map_err(|_| p7_provenance_error("ablation off-run count exceeds signed range"))?;
    i64::try_from(baseline - off_run)
        .map_err(|_| p7_provenance_error("ablation numeric delta exceeds i64"))
}

pub(super) fn p7_required_bool(
    value: &serde_json::Value,
    field: &str,
    message: &'static str,
) -> Result<bool> {
    value
        .get(field)
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| p7_provenance_error(message))
}

pub(super) fn p7_required_array<'a>(
    value: &'a serde_json::Value,
    field: &str,
    message: &'static str,
) -> Result<&'a Vec<serde_json::Value>> {
    value
        .get(field)
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| p7_provenance_error(message))
}

pub(super) fn p7_string_array(
    value: &serde_json::Value,
    message: &'static str,
) -> Result<Vec<String>> {
    value
        .as_array()
        .ok_or_else(|| p7_provenance_error(message))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| p7_provenance_error(message))
        })
        .collect()
}

pub(super) fn p7_row_string_array(value: &serde_json::Value, field: &str) -> Result<Vec<String>> {
    p7_string_array(
        value
            .get(field)
            .ok_or_else(|| p7_provenance_error("detail string array field missing"))?,
        "detail field must be a string array",
    )
}

#[cfg(test)]
pub(super) fn p7_any_gold_hit(gold: &[String], actual: &[String]) -> bool {
    let gold_groups = p7_canonical_groups(gold);
    let actual_groups = p7_canonical_groups(actual);
    !gold_groups.is_empty() && !gold_groups.is_disjoint(&actual_groups)
}

#[cfg(test)]
pub(super) fn p7_all_gold_hit(gold: &[String], actual: &[String]) -> bool {
    let gold_groups = p7_canonical_groups(gold);
    let actual_groups = p7_canonical_groups(actual);
    !gold_groups.is_empty() && gold_groups.is_subset(&actual_groups)
}

pub(super) fn p7_canonical_groups(sources: &[String]) -> BTreeSet<String> {
    sources
        .iter()
        .map(|source| {
            let source = source.trim();
            let direct = bm_core::memory::canonical_recall_evidence_group(source);
            if source.starts_with("external_eval:") || direct == source.to_ascii_lowercase() {
                direct
            } else {
                bm_core::memory::canonical_recall_evidence_group(&format!("external_eval:{source}"))
            }
        })
        .filter(|group| !group.is_empty())
        .collect()
}

pub(super) fn p7_stage_loss_groups(
    gold_groups: &BTreeSet<String>,
    upstream_groups: &BTreeSet<String>,
    downstream_groups: &BTreeSet<String>,
) -> BTreeSet<String> {
    gold_groups
        .intersection(upstream_groups)
        .filter(|group| !downstream_groups.contains(*group))
        .cloned()
        .collect()
}

pub(super) fn p7_loss_entry_groups(entries: &[serde_json::Value]) -> Result<BTreeSet<String>> {
    let raw_groups = entries
        .iter()
        .map(|entry| {
            p7_required_str(
                entry,
                "canonical_evidence_group",
                "P7 loss entry canonical evidence group missing",
            )
            .map(str::to_string)
        })
        .collect::<Result<Vec<_>>>()?;
    let groups = raw_groups.iter().cloned().collect::<BTreeSet<_>>();
    if groups.len() != entries.len()
        || raw_groups
            .iter()
            .any(|group| group != &bm_core::memory::canonical_recall_evidence_group(group))
    {
        return Err(p7_provenance_error(
            "P7 loss ledger groups are not unique opaque canonical ids",
        ));
    }
    Ok(groups)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct P7LossCandidateMatch {
    pub(super) candidate_id: String,
    pub(super) rank: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct P7LossCandidateReason {
    pub(super) candidate_id: String,
    pub(super) drop_reason: String,
}

pub(super) fn validate_p7_loss_entries(
    entries: &[serde_json::Value],
    expected_groups: &BTreeSet<String>,
    expanded: &[P7CandidateEvidence],
    reranked: &[P7CandidateEvidence],
    selected: &[P7CandidateEvidence],
    rendered: &[P7CandidateEvidence],
    delivery: &serde_json::Value,
) -> Result<()> {
    let mut entries_by_group = BTreeMap::new();
    for entry in entries {
        let group = p7_required_str(
            entry,
            "canonical_evidence_group",
            "P7 loss entry canonical evidence group missing",
        )?;
        if entries_by_group.insert(group.to_string(), entry).is_some() {
            return Err(p7_provenance_error(
                "P7 loss ledger contains duplicate canonical evidence groups",
            ));
        }
    }
    for group in expected_groups {
        let entry = entries_by_group
            .get(group)
            .ok_or_else(|| p7_provenance_error("P7 loss ledger entry missing"))?;
        let expanded_matches = p7_expected_loss_matches(group, expanded);
        let reranked_matches = p7_expected_loss_matches(group, reranked);
        let selected_matches = p7_expected_loss_matches(group, selected);
        let rendered_matches = p7_expected_loss_matches(group, rendered);
        if p7_claimed_loss_matches(entry, "expanded_matches")? != expanded_matches
            || p7_claimed_loss_matches(entry, "reranked_matches")? != reranked_matches
            || p7_claimed_loss_matches(entry, "selected_matches")? != selected_matches
            || p7_claimed_loss_matches(entry, "rendered_matches")? != rendered_matches
        {
            return Err(p7_provenance_error(
                "P7 loss ledger candidate matches or ranks disagree with SDK stages",
            ));
        }
        let expected_selection_losses = p7_expected_loss_reasons(
            delivery,
            "selection_decisions",
            "selected",
            &expanded_matches,
        )?;
        let expected_render_losses =
            p7_expected_loss_reasons(delivery, "render_decisions", "rendered", &selected_matches)?;
        if p7_claimed_loss_reasons(entry, "selection_losses")? != expected_selection_losses
            || p7_claimed_loss_reasons(entry, "render_losses")? != expected_render_losses
        {
            return Err(p7_provenance_error(
                "P7 loss ledger candidate-bound drop reasons disagree with delivery decisions",
            ));
        }
    }
    Ok(())
}

pub(super) fn p7_expected_loss_matches(
    group: &str,
    candidates: &[P7CandidateEvidence],
) -> Vec<P7LossCandidateMatch> {
    candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| {
            candidate
                .canonical_evidence_groups
                .iter()
                .any(|candidate_group| candidate_group == group)
        })
        .map(|(index, candidate)| P7LossCandidateMatch {
            candidate_id: candidate.candidate_id.clone(),
            rank: index + 1,
        })
        .collect()
}

pub(super) fn p7_claimed_loss_matches(
    entry: &serde_json::Value,
    field: &str,
) -> Result<Vec<P7LossCandidateMatch>> {
    p7_required_array(entry, field, "P7 loss stage matches missing")?
        .iter()
        .map(|item| {
            Ok(P7LossCandidateMatch {
                candidate_id: p7_required_str(
                    item,
                    "candidate_id",
                    "P7 loss match candidate id missing",
                )?
                .to_string(),
                rank: p7_required_usize(item, "rank", "P7 loss match rank missing")?,
            })
        })
        .collect()
}

pub(super) fn p7_expected_loss_reasons(
    delivery: &serde_json::Value,
    decisions_field: &str,
    accepted_field: &str,
    upstream_matches: &[P7LossCandidateMatch],
) -> Result<Vec<P7LossCandidateReason>> {
    let mut decisions = BTreeMap::new();
    for decision in p7_required_array(delivery, decisions_field, "P7 delivery decisions missing")? {
        let candidate_id = p7_required_str(
            decision,
            "candidate_id",
            "P7 delivery decision candidate id missing",
        )?;
        if decisions
            .insert(candidate_id.to_string(), decision)
            .is_some()
        {
            return Err(p7_provenance_error(
                "P7 delivery decisions contain duplicate candidate ids",
            ));
        }
    }
    let mut losses = Vec::new();
    for candidate in upstream_matches {
        let Some(decision) = decisions.get(&candidate.candidate_id) else {
            continue;
        };
        if p7_required_bool(
            decision,
            accepted_field,
            "P7 delivery decision acceptance flag missing",
        )? {
            continue;
        }
        if let Some(reason) = decision
            .get("drop_reason")
            .and_then(serde_json::Value::as_str)
        {
            losses.push(P7LossCandidateReason {
                candidate_id: candidate.candidate_id.clone(),
                drop_reason: reason.to_string(),
            });
        }
    }
    Ok(losses)
}

pub(super) fn p7_claimed_loss_reasons(
    entry: &serde_json::Value,
    field: &str,
) -> Result<Vec<P7LossCandidateReason>> {
    p7_required_array(entry, field, "P7 candidate-bound losses missing")?
        .iter()
        .map(|item| {
            Ok(P7LossCandidateReason {
                candidate_id: p7_required_str(
                    item,
                    "candidate_id",
                    "P7 loss candidate id missing",
                )?
                .to_string(),
                drop_reason: p7_required_str(item, "drop_reason", "P7 loss drop reason missing")?
                    .to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
pub(super) fn p7_gold_group_hit_count(gold_groups: &BTreeSet<String>, refs: &[String]) -> usize {
    let actual_groups = p7_canonical_groups(refs);
    gold_groups.intersection(&actual_groups).count()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct P7CandidateEvidence {
    pub(super) candidate_id: String,
    pub(super) canonical_evidence_groups: Vec<String>,
}

pub(super) fn p7_stage_candidates(
    row: &serde_json::Value,
    field: &str,
) -> Result<Vec<P7CandidateEvidence>> {
    let reports = row
        .get("sdk_stage_candidates")
        .ok_or_else(|| p7_provenance_error("SDK stage candidate reports missing"))?;
    p7_candidate_evidence_array(
        reports
            .get(field)
            .ok_or_else(|| p7_provenance_error("SDK stage candidate report missing"))?,
    )
}

pub(super) fn p7_ablation_candidates(
    slice: &serde_json::Value,
    field: &str,
) -> Result<Vec<P7CandidateEvidence>> {
    p7_candidate_evidence_array(
        slice
            .get(field)
            .ok_or_else(|| p7_provenance_error("ablation candidate-bound report missing"))?,
    )
}

pub(super) fn p7_candidate_evidence_array(
    value: &serde_json::Value,
) -> Result<Vec<P7CandidateEvidence>> {
    let entries = value
        .as_array()
        .ok_or_else(|| p7_provenance_error("SDK candidate report must be an array"))?;
    let mut candidates = Vec::with_capacity(entries.len());
    let mut seen_candidate_ids = BTreeSet::new();
    for entry in entries {
        let candidate_id =
            p7_required_str(entry, "candidate_id", "SDK candidate report id missing")?;
        if candidate_id.trim().is_empty() {
            return Err(p7_provenance_error("SDK candidate report id is empty"));
        }
        if !seen_candidate_ids.insert(candidate_id.to_string()) {
            return Err(p7_provenance_error("SDK candidate report id is duplicated"));
        }
        let raw_groups = p7_row_string_array(entry, "canonical_evidence_groups")?;
        let groups = raw_groups
            .iter()
            .map(|group| bm_core::memory::canonical_recall_evidence_group(group))
            .collect::<BTreeSet<_>>();
        let ordered_groups = groups.iter().cloned().collect::<Vec<_>>();
        if groups.len() != raw_groups.len()
            || raw_groups != ordered_groups
            || raw_groups
                .iter()
                .any(|group| group != &bm_core::memory::canonical_recall_evidence_group(group))
        {
            return Err(p7_provenance_error(
                "SDK candidate report groups are not unique opaque canonical ids",
            ));
        }
        candidates.push(P7CandidateEvidence {
            candidate_id: candidate_id.to_string(),
            canonical_evidence_groups: groups.into_iter().collect(),
        });
    }
    Ok(candidates)
}

pub(super) fn p7_authoritative_evidence_index(
    value: &serde_json::Value,
) -> Result<Vec<P7CandidateEvidence>> {
    let candidates = p7_candidate_evidence_array(value)?;
    if candidates
        .windows(2)
        .any(|window| window[0].candidate_id >= window[1].candidate_id)
    {
        return Err(p7_provenance_error(
            "SDK authoritative evidence index is not sorted by candidate id",
        ));
    }
    Ok(candidates)
}

pub(super) fn p7_candidate_evidence_map(
    candidates: &[P7CandidateEvidence],
) -> BTreeMap<String, BTreeSet<String>> {
    candidates
        .iter()
        .map(|candidate| {
            (
                candidate.candidate_id.clone(),
                candidate
                    .canonical_evidence_groups
                    .iter()
                    .cloned()
                    .collect(),
            )
        })
        .collect()
}

pub(super) fn p7_require_full_candidate_bindings(
    evidence_by_candidate: &BTreeMap<String, BTreeSet<String>>,
    candidates: &[P7CandidateEvidence],
) -> Result<()> {
    for candidate in candidates {
        let groups = candidate
            .canonical_evidence_groups
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>();
        if groups.is_empty() {
            return Err(p7_provenance_error(
                "selected candidate authoritative evidence binding is empty",
            ));
        }
        if evidence_by_candidate.get(&candidate.candidate_id) != Some(&groups) {
            return Err(p7_provenance_error(
                "selected candidate differs from the report-wide authoritative evidence index",
            ));
        }
    }
    Ok(())
}

pub(super) fn p7_require_candidate_binding_subsets(
    evidence_by_candidate: &BTreeMap<String, BTreeSet<String>>,
    candidates: &[P7CandidateEvidence],
) -> Result<()> {
    for candidate in candidates {
        let groups = candidate
            .canonical_evidence_groups
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>();
        let Some(authoritative_groups) = evidence_by_candidate.get(&candidate.candidate_id) else {
            return Err(p7_provenance_error(
                "stage candidate is absent from the report-wide authoritative evidence index",
            ));
        };
        if !groups.is_subset(authoritative_groups) {
            return Err(p7_provenance_error(
                "stage candidate evidence exceeds its report-wide authoritative binding",
            ));
        }
    }
    Ok(())
}

pub(super) fn p7_require_rendered_candidate_bindings(
    evidence_by_candidate: &BTreeMap<String, BTreeSet<String>>,
    selected_by_candidate: &BTreeMap<String, BTreeSet<String>>,
    candidates: &[P7CandidateEvidence],
) -> Result<()> {
    for candidate in candidates {
        let groups = candidate
            .canonical_evidence_groups
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>();
        if groups.is_empty() {
            return Err(p7_provenance_error(
                "rendered candidate evidence binding is empty",
            ));
        }
        let Some(authoritative_groups) = evidence_by_candidate.get(&candidate.candidate_id) else {
            return Err(p7_provenance_error(
                "rendered candidate is absent from the report-wide authoritative evidence index",
            ));
        };
        let Some(selected_groups) = selected_by_candidate.get(&candidate.candidate_id) else {
            return Err(p7_provenance_error(
                "rendered candidate is absent from the corresponding selected surface",
            ));
        };
        if !groups.is_subset(authoritative_groups) || !groups.is_subset(selected_groups) {
            return Err(p7_provenance_error(
                "rendered candidate evidence exceeds its authoritative selected binding",
            ));
        }
    }
    Ok(())
}

pub(super) fn p7_affected_ablation_candidate_ids(
    baseline_selected: &[P7CandidateEvidence],
    off_selected: &[P7CandidateEvidence],
    baseline_rendered: &[P7CandidateEvidence],
    off_rendered: &[P7CandidateEvidence],
) -> BTreeSet<String> {
    let baseline_selected = p7_candidate_evidence_map(baseline_selected);
    let off_selected = p7_candidate_evidence_map(off_selected);
    let baseline_rendered = p7_candidate_evidence_map(baseline_rendered);
    let off_rendered = p7_candidate_evidence_map(off_rendered);
    baseline_selected
        .keys()
        .chain(off_selected.keys())
        .chain(baseline_rendered.keys())
        .chain(off_rendered.keys())
        .filter(|candidate_id| {
            baseline_selected.get(*candidate_id) != off_selected.get(*candidate_id)
                || baseline_rendered.get(*candidate_id) != off_rendered.get(*candidate_id)
        })
        .cloned()
        .collect()
}

pub(super) fn p7_matched_gold_group_set(
    gold: &[String],
    candidates: &[P7CandidateEvidence],
) -> BTreeSet<String> {
    p7_match_gold_groups(gold, candidates)
        .into_iter()
        .map(|(_, group)| group)
        .collect()
}

pub(super) fn validate_p7_stage_candidate_reports(row: &serde_json::Value) -> Result<()> {
    let evidence_index = p7_authoritative_evidence_index(
        row.get("evidence_ref_index")
            .ok_or_else(|| p7_provenance_error("SDK safe evidence index missing"))?,
    )?;
    let evidence_by_candidate = p7_candidate_evidence_map(&evidence_index);
    for field in ["source", "expanded", "reranked"] {
        p7_require_candidate_binding_subsets(
            &evidence_by_candidate,
            &p7_stage_candidates(row, field)?,
        )?;
    }
    p7_require_full_candidate_bindings(
        &evidence_by_candidate,
        &p7_stage_candidates(row, "eval_selected")?,
    )?;
    let eval_selected = p7_candidate_evidence_map(&p7_stage_candidates(row, "eval_selected")?);
    p7_require_rendered_candidate_bindings(
        &evidence_by_candidate,
        &eval_selected,
        &p7_stage_candidates(row, "eval_rendered")?,
    )?;

    let eval_delivery = row
        .get("eval_delivery_report")
        .ok_or_else(|| p7_provenance_error("eval delivery report missing"))?;
    let final_delivery = row
        .get("final_projection_delivery_report")
        .ok_or_else(|| p7_provenance_error("final projection delivery report missing"))?;
    for (field, expected) in [
        (
            "eval_selected",
            p7_selected_candidates_from_delivery(eval_delivery)?,
        ),
        (
            "eval_rendered",
            p7_rendered_candidates_from_delivery(eval_delivery)?,
        ),
        (
            "projection_selected",
            p7_selected_candidates_from_delivery(final_delivery)?,
        ),
        (
            "final_rendered",
            p7_rendered_candidates_from_delivery(final_delivery)?,
        ),
    ] {
        if p7_candidate_evidence_map(&p7_stage_candidates(row, field)?)
            != p7_candidate_evidence_map(&expected)
        {
            return Err(p7_provenance_error(
                "SDK stage candidate report differs from delivery owner",
            ));
        }
    }

    for (field, stage) in [
        ("source_sources", "source"),
        ("expanded_sources", "expanded"),
        ("reranked_sources", "reranked"),
        ("selected_sources", "eval_selected"),
        ("projection_selected_sources", "projection_selected"),
        ("rendered_sources", "final_rendered"),
    ] {
        let diagnostic_groups = p7_row_string_array(row, field)?;
        if diagnostic_groups
            .iter()
            .any(|group| group != &bm_core::memory::canonical_recall_evidence_group(group))
            || p7_canonical_groups(&diagnostic_groups)
                != p7_candidate_evidence_groups(&p7_stage_candidates(row, stage)?)
                    .into_iter()
                    .collect()
        {
            return Err(p7_provenance_error(
                "diagnostic stage groups differ from raw SDK candidate reports",
            ));
        }
    }
    Ok(())
}

pub(super) fn p7_match_gold_groups(
    gold: &[String],
    candidates: &[P7CandidateEvidence],
) -> Vec<(String, String)> {
    let gold_groups = p7_canonical_groups(gold).into_iter().collect::<Vec<_>>();
    let mut groups_by_candidate = BTreeMap::<String, BTreeSet<String>>::new();
    for candidate in candidates {
        if candidate.candidate_id.trim().is_empty() {
            continue;
        }
        let groups = groups_by_candidate
            .entry(candidate.candidate_id.clone())
            .or_default();
        for group in &candidate.canonical_evidence_groups {
            let group = bm_core::memory::canonical_recall_evidence_group(group);
            if !group.is_empty() {
                groups.insert(group);
            }
        }
    }
    let candidates = groups_by_candidate.into_iter().collect::<Vec<_>>();
    let mut owner_by_gold = vec![None; gold_groups.len()];
    for candidate_index in 0..candidates.len() {
        let mut visited_gold = vec![false; gold_groups.len()];
        p7_augment_gold_match(
            candidate_index,
            &candidates,
            &gold_groups,
            &mut owner_by_gold,
            &mut visited_gold,
        );
    }
    owner_by_gold
        .into_iter()
        .enumerate()
        .filter_map(|(gold_index, candidate_index)| {
            candidate_index.map(|candidate_index| {
                (
                    candidates[candidate_index].0.clone(),
                    gold_groups[gold_index].clone(),
                )
            })
        })
        .collect()
}

pub(super) fn p7_augment_gold_match(
    candidate_index: usize,
    candidates: &[(String, BTreeSet<String>)],
    gold_groups: &[String],
    owner_by_gold: &mut [Option<usize>],
    visited_gold: &mut [bool],
) -> bool {
    for (gold_index, gold_group) in gold_groups.iter().enumerate() {
        if visited_gold[gold_index] || !candidates[candidate_index].1.contains(gold_group) {
            continue;
        }
        visited_gold[gold_index] = true;
        if owner_by_gold[gold_index].is_none_or(|owner| {
            p7_augment_gold_match(owner, candidates, gold_groups, owner_by_gold, visited_gold)
        }) {
            owner_by_gold[gold_index] = Some(candidate_index);
            return true;
        }
    }
    false
}

pub(super) fn p7_increment(map: &mut BTreeMap<String, usize>, key: &str, value: usize) {
    let entry = map.entry(key.to_string()).or_default();
    *entry = entry.saturating_add(value);
}

pub(super) fn p7_increment_i64(map: &mut BTreeMap<String, i64>, key: &str, value: i64) {
    let entry = map.entry(key.to_string()).or_default();
    *entry = entry.saturating_add(value);
}

pub(super) fn add_usize_map(
    target: &mut BTreeMap<String, usize>,
    source: &BTreeMap<String, usize>,
) {
    for (key, value) in source {
        p7_increment(target, key, *value);
    }
}

pub(super) fn add_i64_map(target: &mut BTreeMap<String, i64>, source: &BTreeMap<String, i64>) {
    for (key, value) in source {
        p7_increment_i64(target, key, *value);
    }
}

pub(super) fn add_stage_hit_counts(
    target: &mut W4ExternalNoisyStageHitCounts,
    source: &W4ExternalNoisyStageHitCounts,
) {
    target.source_any_evidence_hit += source.source_any_evidence_hit;
    target.source_all_evidence_hit += source.source_all_evidence_hit;
    target.expanded_any_evidence_hit += source.expanded_any_evidence_hit;
    target.expanded_all_evidence_hit += source.expanded_all_evidence_hit;
    target.reranked_any_evidence_hit += source.reranked_any_evidence_hit;
    target.reranked_all_evidence_hit += source.reranked_all_evidence_hit;
    target.selected_any_evidence_hit += source.selected_any_evidence_hit;
    target.selected_all_evidence_hit += source.selected_all_evidence_hit;
    target.projection_selected_any_evidence_hit += source.projection_selected_any_evidence_hit;
    target.projection_selected_all_evidence_hit += source.projection_selected_all_evidence_hit;
    target.rendered_any_evidence_hit += source.rendered_any_evidence_hit;
    target.rendered_all_evidence_hit += source.rendered_all_evidence_hit;
}

pub(super) fn add_index_diagnostics(
    target: &mut W4ExternalNoisyIndexDiagnostics,
    source: &W4ExternalNoisyIndexDiagnostics,
) {
    macro_rules! add_fields {
        ($($field:ident),+ $(,)?) => {
            $(target.$field = target.$field.saturating_add(source.$field);)+
        };
    }
    add_fields!(
        questions_with_index_report,
        index_used_questions,
        fallback_full_scan_questions,
        source_candidate_count,
        matched_source_anchor_count,
        unmatched_source_anchor_count,
        indexed_neighbor_count,
        filtered_node_count,
        filtered_edge_count,
        filtered_backlink_count,
        failure_count,
        graph_manifest_contract_verified_questions,
        graph_selected_dependency_chain_verified_questions,
        graph_full_scope_closure_verified_questions,
        graph_manifest_generation_present_questions,
        graph_revision_present_questions,
        graph_scope_digest_present_questions,
        graph_maintenance_required_questions,
        graph_incident_questions,
        graph_read_path_mutation_delta,
        facet_questions_with_index_report,
        facet_index_used_questions,
        facet_report_only_questions,
        facet_fallback_full_scan_questions,
        facet_source_candidate_count,
        facet_matched_source_candidate_count,
        facet_posting_key_lookup_count,
        facet_manifest_matched_posting_count,
        facet_posting_doc_read_count,
        facet_owner_key_lookup_count,
        facet_owner_doc_read_count,
        facet_zero_posting_key_lookup_questions,
        facet_clean_zero_hit_questions,
        facet_manifest_integrity_verified_questions,
        facet_manifest_integrity_failure_count,
        facet_exact_match_count,
        facet_expanded_match_count,
        facet_failure_count,
    );
}

pub(super) fn add_w41_diagnostics(
    target: &mut W4ExternalNoisyW41Diagnostics,
    source: &W4ExternalNoisyW41Diagnostics,
) {
    target.questions_with_w4_1_diagnostics = target
        .questions_with_w4_1_diagnostics
        .saturating_add(source.questions_with_w4_1_diagnostics);
    add_usize_map(
        &mut target.first_any_hit_stage_counts,
        &source.first_any_hit_stage_counts,
    );
    add_usize_map(
        &mut target.first_all_hit_stage_counts,
        &source.first_all_hit_stage_counts,
    );
    add_usize_map(
        &mut target.missing_gold_by_stage_counts,
        &source.missing_gold_by_stage_counts,
    );
    target.miss_after_expanded_count = target
        .miss_after_expanded_count
        .saturating_add(source.miss_after_expanded_count);
    target.gold_rank_found_count = target
        .gold_rank_found_count
        .saturating_add(source.gold_rank_found_count);
    target.gold_rank_missing_count = target
        .gold_rank_missing_count
        .saturating_add(source.gold_rank_missing_count);
    target.gold_rank_sum = target.gold_rank_sum.saturating_add(source.gold_rank_sum);
    target.truncated_count = target
        .truncated_count
        .saturating_add(source.truncated_count);
    add_usize_map(
        &mut target.blocked_reason_counts,
        &source.blocked_reason_counts,
    );
    add_usize_map(
        &mut target.question_type_counts,
        &source.question_type_counts,
    );
    add_usize_map(
        &mut target.evidence_count_buckets,
        &source.evidence_count_buckets,
    );
    target.source_signature_count = target
        .source_signature_count
        .saturating_add(source.source_signature_count);
    target.repeated_source_signature_questions = target
        .repeated_source_signature_questions
        .saturating_add(source.repeated_source_signature_questions);
}

pub(super) fn add_facet_ablation(
    target: &mut W4ExternalNoisyFacetAblationDiagnostics,
    source: &W4ExternalNoisyFacetAblationDiagnostics,
) {
    target.questions_with_ablation_report += source.questions_with_ablation_report;
    add_usize_map(&mut target.method_counts, &source.method_counts);
    target.delivery_contribution_proven_questions += source.delivery_contribution_proven_questions;
    target.render_growth += source.render_growth;
    add_usize_map(
        &mut target.required_slice_counts,
        &source.required_slice_counts,
    );
    add_usize_map(
        &mut target.report_available_slice_counts,
        &source.report_available_slice_counts,
    );
    add_usize_map(
        &mut target.delivery_contribution_proven_slice_counts,
        &source.delivery_contribution_proven_slice_counts,
    );
    target.delivery_affected_candidate_occurrences +=
        source.delivery_affected_candidate_occurrences;
    add_i64_map(
        &mut target.selected_evidence_hit_delta,
        &source.selected_evidence_hit_delta,
    );
    add_i64_map(
        &mut target.rendered_evidence_hit_delta,
        &source.rendered_evidence_hit_delta,
    );
    add_usize_map(
        &mut target.selected_all_hit_loss_count,
        &source.selected_all_hit_loss_count,
    );
    add_usize_map(
        &mut target.evidence_family_rotation_selected_all_hit_loss_count,
        &source.evidence_family_rotation_selected_all_hit_loss_count,
    );
    add_usize_map(
        &mut target.rendered_all_hit_loss_count,
        &source.rendered_all_hit_loss_count,
    );
    add_i64_map(
        &mut target.expanded_candidate_delta,
        &source.expanded_candidate_delta,
    );
    add_i64_map(
        &mut target.selected_candidate_delta,
        &source.selected_candidate_delta,
    );
    add_i64_map(
        &mut target.rendered_candidate_delta,
        &source.rendered_candidate_delta,
    );
    add_i64_map(&mut target.rendered_char_delta, &source.rendered_char_delta);
    add_usize_map(
        &mut target.blocked_reason_counts,
        &source.blocked_reason_counts,
    );
}

pub(super) fn add_p7_loss(
    target: &mut W4ExternalNoisyP7LossDiagnostics,
    source: &W4ExternalNoisyP7LossDiagnostics,
) {
    target.questions_with_loss_ledger += source.questions_with_loss_ledger;
    target.expanded_hit_selected_miss_questions += source.expanded_hit_selected_miss_questions;
    target.eval_selected_hit_rendered_miss_questions +=
        source.eval_selected_hit_rendered_miss_questions;
    target.expanded_hit_selected_miss_evidence += source.expanded_hit_selected_miss_evidence;
    target.eval_selected_hit_rendered_miss_evidence +=
        source.eval_selected_hit_rendered_miss_evidence;
    target.eval_selected_hit_projection_selected_miss_questions +=
        source.eval_selected_hit_projection_selected_miss_questions;
    target.eval_selected_hit_projection_selected_miss_evidence +=
        source.eval_selected_hit_projection_selected_miss_evidence;
    target.selected_hit_final_rendered_miss_questions +=
        source.selected_hit_final_rendered_miss_questions;
    target.selected_hit_final_rendered_miss_evidence +=
        source.selected_hit_final_rendered_miss_evidence;
    target.eval_truncated_count += source.eval_truncated_count;
    add_usize_map(
        &mut target.eval_blocked_reason_counts,
        &source.eval_blocked_reason_counts,
    );
}

pub(super) fn add_p7_production_delivery(
    target: &mut W4ExternalNoisyP7ProductionDeliveryDiagnostics,
    source: &W4ExternalNoisyP7ProductionDeliveryDiagnostics,
) {
    target.questions_with_delivery_report += source.questions_with_delivery_report;
    target.eval_selected_matches_delivery_questions +=
        source.eval_selected_matches_delivery_questions;
    target.eval_rendered_matches_delivery_questions +=
        source.eval_rendered_matches_delivery_questions;
    target.projection_selected_sources_proven_questions +=
        source.projection_selected_sources_proven_questions;
    target.projection_delivery_proof_questions += source.projection_delivery_proof_questions;
    target.final_projection_integrity_questions += source.final_projection_integrity_questions;
    target.final_projection_integrity_passed_questions +=
        source.final_projection_integrity_passed_questions;
    target.final_projection_raw_private_violation_count +=
        source.final_projection_raw_private_violation_count;
    target.final_projection_blocked_source_count += source.final_projection_blocked_source_count;
    target.final_projection_redacted_source_count += source.final_projection_redacted_source_count;
    add_usize_map(
        &mut target.schema_version_counts,
        &source.schema_version_counts,
    );
    target.render_growth += source.render_growth;
    target.privacy_leak_count += source.privacy_leak_count;
    target.cross_subject_leak_count += source.cross_subject_leak_count;
    target.raw_soul_private_material_count += source.raw_soul_private_material_count;
    add_usize_map(
        &mut target.blocked_reason_counts,
        &source.blocked_reason_counts,
    );
    add_usize_map(
        &mut target.delivery_drop_reason_counts,
        &source.delivery_drop_reason_counts,
    );
}

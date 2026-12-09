#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

#[cfg(test)]
mod eval_recall_evidence_index_tests {
    use super::super::*;

    fn candidate(candidate_id: &str, evidence_refs: &[&str]) -> MemoryEvalRecallCandidate {
        MemoryEvalRecallCandidate {
            candidate_id: candidate_id.to_string(),
            evidence_refs: evidence_refs
                .iter()
                .map(|reference| (*reference).to_string())
                .collect(),
            ..MemoryEvalRecallCandidate::default()
        }
    }

    fn binding(
        candidate_id: &str,
        evidence_refs: &[&str],
    ) -> crate::MemoryEvalRecallCandidateEvidenceBinding {
        crate::MemoryEvalRecallCandidateEvidenceBinding {
            candidate_id: candidate_id.to_string(),
            canonical_evidence_groups: evidence_refs
                .iter()
                .map(|reference| canonical_recall_evidence_group(reference))
                .collect(),
        }
    }

    #[test]
    fn evidence_index_closes_over_off_run_selected_candidates() {
        let baseline = candidate("candidate-baseline", &["turn:baseline"]);
        let report = crate::MemoryEvalRecallAblationReport {
            slices: vec![crate::MemoryEvalRecallAblationSlice {
                off_run_selected_candidate_bindings: vec![binding(
                    "candidate-off-run",
                    &["turn:off-run"],
                )],
                ..crate::MemoryEvalRecallAblationSlice::default()
            }],
            ..crate::MemoryEvalRecallAblationReport::default()
        };

        let index = build_eval_recall_evidence_ref_index(&[baseline], &report)
            .expect("report-wide evidence index");

        assert!(index.iter().any(|entry| {
            entry.candidate_id == "candidate-off-run"
                && entry.evidence_refs == vec![canonical_recall_evidence_group("turn:off-run")]
        }));
    }

    #[test]
    fn evidence_index_rejects_conflicting_full_bindings() {
        let baseline = candidate("candidate-shared", &["turn:baseline"]);
        let report = crate::MemoryEvalRecallAblationReport {
            slices: vec![crate::MemoryEvalRecallAblationSlice {
                off_run_selected_candidate_bindings: vec![binding(
                    "candidate-shared",
                    &["turn:conflict"],
                )],
                ..crate::MemoryEvalRecallAblationSlice::default()
            }],
            ..crate::MemoryEvalRecallAblationReport::default()
        };

        assert!(build_eval_recall_evidence_ref_index(&[baseline], &report).is_err());
    }

    #[test]
    fn evidence_index_accepts_rendered_subset() {
        let baseline = candidate("candidate-shared", &["turn:first", "turn:second"]);
        let report = crate::MemoryEvalRecallAblationReport {
            slices: vec![crate::MemoryEvalRecallAblationSlice {
                baseline_selected_candidate_bindings: vec![binding(
                    "candidate-shared",
                    &["turn:first", "turn:second"],
                )],
                baseline_rendered_candidate_bindings: vec![binding(
                    "candidate-shared",
                    &["turn:second"],
                )],
                ..crate::MemoryEvalRecallAblationSlice::default()
            }],
            ..crate::MemoryEvalRecallAblationReport::default()
        };

        build_eval_recall_evidence_ref_index(&[baseline], &report)
            .expect("rendered evidence may be a deduped subset of the full binding");
    }

    #[test]
    fn evidence_index_rejects_rendered_evidence_expansion() {
        let baseline = candidate("candidate-shared", &["turn:first"]);
        let report = crate::MemoryEvalRecallAblationReport {
            slices: vec![crate::MemoryEvalRecallAblationSlice {
                baseline_rendered_candidate_bindings: vec![binding(
                    "candidate-shared",
                    &["turn:first", "turn:second"],
                )],
                ..crate::MemoryEvalRecallAblationSlice::default()
            }],
            ..crate::MemoryEvalRecallAblationReport::default()
        };

        assert!(build_eval_recall_evidence_ref_index(&[baseline], &report).is_err());
    }

    #[test]
    fn evidence_index_rejects_rendered_candidate_without_full_binding() {
        let report = crate::MemoryEvalRecallAblationReport {
            slices: vec![crate::MemoryEvalRecallAblationSlice {
                off_run_rendered_candidate_bindings: vec![binding(
                    "candidate-rendered-only",
                    &["turn:first"],
                )],
                ..crate::MemoryEvalRecallAblationSlice::default()
            }],
            ..crate::MemoryEvalRecallAblationReport::default()
        };

        assert!(build_eval_recall_evidence_ref_index(&[], &report).is_err());
    }

    #[test]
    fn evidence_index_is_canonical_sorted_and_unique() {
        let baseline = candidate("candidate-z", &["turn:second", "turn:first", "turn:first"]);
        let earlier = candidate("candidate-a", &["turn:third"]);

        let index = build_eval_recall_evidence_ref_index(
            &[baseline, earlier],
            &crate::MemoryEvalRecallAblationReport::default(),
        )
        .expect("deterministic evidence index");

        assert_eq!(
            index
                .iter()
                .map(|entry| entry.candidate_id.as_str())
                .collect::<Vec<_>>(),
            vec!["candidate-a", "candidate-z"]
        );
        let mut expected_groups = vec![
            canonical_recall_evidence_group("turn:first"),
            canonical_recall_evidence_group("turn:second"),
        ];
        expected_groups.sort();
        assert_eq!(index[1].evidence_refs, expected_groups);
    }

    #[test]
    fn evidence_index_rejects_empty_candidate_id_and_empty_selected_evidence() {
        assert!(build_eval_recall_evidence_ref_index(
            &[candidate("", &["turn:first"])],
            &crate::MemoryEvalRecallAblationReport::default(),
        )
        .is_err());

        let report = crate::MemoryEvalRecallAblationReport {
            slices: vec![crate::MemoryEvalRecallAblationSlice {
                off_run_selected_candidate_bindings: vec![binding("candidate-empty", &[])],
                ..crate::MemoryEvalRecallAblationSlice::default()
            }],
            ..crate::MemoryEvalRecallAblationReport::default()
        };
        assert!(build_eval_recall_evidence_ref_index(&[], &report).is_err());
    }

    #[test]
    fn evidence_index_rejects_empty_rendered_evidence() {
        let baseline = candidate("candidate-shared", &["turn:first"]);
        let report = crate::MemoryEvalRecallAblationReport {
            slices: vec![crate::MemoryEvalRecallAblationSlice {
                baseline_selected_candidate_bindings: vec![binding(
                    "candidate-shared",
                    &["turn:first"],
                )],
                baseline_rendered_candidate_bindings: vec![binding("candidate-shared", &[])],
                ..crate::MemoryEvalRecallAblationSlice::default()
            }],
            ..crate::MemoryEvalRecallAblationReport::default()
        };

        assert!(build_eval_recall_evidence_ref_index(&[baseline], &report).is_err());
    }
}

pub(super) fn build_eval_recall_stage_diagnostics(
    input: EvalRecallStageDiagnosticInput<'_>,
) -> MemoryEvalRecallStageDiagnostics {
    let EvalRecallStageDiagnosticInput {
        benchmark_context,
        source_candidates,
        graph_anchor_candidates,
        expanded_candidates,
        reranked_candidates,
        selected_candidates,
        rendered_candidates,
        recall,
        ablation_report,
    } = input;
    let gold_evidence_refs = benchmark_context
        .map(|context| context.expected_evidence_refs.clone())
        .unwrap_or_default();
    let stages = [
        ("source", source_candidates),
        ("expanded", expanded_candidates),
        ("reranked", reranked_candidates),
        ("selected", selected_candidates),
        ("rendered", rendered_candidates),
    ];
    let mut matched_gold_by_stage = Vec::new();
    let mut missing_gold_by_stage = Vec::new();
    let mut gold_rank_by_stage = Vec::new();
    let mut first_any_hit_stage = None;
    let mut first_all_hit_stage = None;
    let mut expanded_missing = gold_evidence_refs.clone();

    for (stage, candidates) in stages {
        let matched_evidence_refs =
            matched_evidence_for_k(&gold_evidence_refs, candidates, candidates.len().max(1));
        let missing_evidence_refs =
            missing_from_expected(&gold_evidence_refs, &matched_evidence_refs);
        if stage == "expanded" {
            expanded_missing = missing_evidence_refs.clone();
        }
        if first_any_hit_stage.is_none() && !matched_evidence_refs.is_empty() {
            first_any_hit_stage = Some(stage.to_string());
        }
        if first_all_hit_stage.is_none()
            && !gold_evidence_refs.is_empty()
            && missing_evidence_refs.is_empty()
        {
            first_all_hit_stage = Some(stage.to_string());
        }
        matched_gold_by_stage.push(MemoryEvalRecallStageEvidenceRefs {
            stage: stage.to_string(),
            evidence_refs: matched_evidence_refs,
        });
        missing_gold_by_stage.push(MemoryEvalRecallStageEvidenceRefs {
            stage: stage.to_string(),
            evidence_refs: missing_evidence_refs,
        });
        for evidence_ref in &gold_evidence_refs {
            gold_rank_by_stage.push(MemoryEvalRecallGoldRank {
                stage: stage.to_string(),
                evidence_ref: evidence_ref.clone(),
                rank: evidence_rank_in_candidates(evidence_ref, candidates),
            });
        }
    }

    let mut source_anchor_ids = recall.graph_index_report.source_anchor_ids.clone();
    if source_anchor_ids.is_empty() {
        source_anchor_ids = source_candidates
            .iter()
            .map(|candidate| candidate.candidate_id.clone())
            .collect();
    }
    let graph_anchor_candidate_ids = graph_anchor_candidates
        .iter()
        .map(|candidate| candidate.candidate_id.clone())
        .collect::<Vec<_>>();
    let expanded_node_ids = if recall.graph_index_report.expanded_node_ids.is_empty() {
        recall.graph_rerank.graph_neighbor_ids.clone()
    } else {
        recall.graph_index_report.expanded_node_ids.clone()
    };
    let mut rendered_evidence_refs = Vec::new();
    for candidate in rendered_candidates {
        for evidence_ref in &candidate.evidence_refs {
            push_unique_string(&mut rendered_evidence_refs, evidence_ref.clone());
        }
    }
    let facet_stage = build_eval_recall_facet_stage_diagnostics(
        recall,
        !gold_evidence_refs.is_empty() && !expanded_missing.is_empty(),
        expanded_missing.clone(),
        rendered_candidates.len(),
    );
    let loss_ledger = build_eval_recall_loss_ledger(
        &gold_evidence_refs,
        expanded_candidates,
        reranked_candidates,
        selected_candidates,
        rendered_candidates,
        &recall.delivery_report,
    );
    MemoryEvalRecallStageDiagnostics {
        suite: benchmark_context
            .map(|context| context.suite.clone())
            .unwrap_or_default(),
        question_id: benchmark_context
            .map(|context| context.question_id.clone())
            .unwrap_or_default(),
        question_type: benchmark_context
            .map(|context| context.question_type.clone())
            .unwrap_or_default(),
        evidence_count: gold_evidence_refs.len(),
        gold_evidence_refs: gold_evidence_refs.clone(),
        first_any_hit_stage,
        first_all_hit_stage,
        matched_gold_by_stage,
        missing_gold_by_stage,
        gold_rank_by_stage,
        miss_after_expanded: !gold_evidence_refs.is_empty() && !expanded_missing.is_empty(),
        source_anchor_ids,
        graph_anchor_candidate_ids,
        expanded_node_ids,
        graph_neighbor_ids: recall.graph_rerank.graph_neighbor_ids.clone(),
        graph_distance_to_gold: graph_distance_to_gold(
            &gold_evidence_refs,
            source_candidates,
            graph_anchor_candidates,
            expanded_candidates,
            &recall.graph_rerank.graph_neighbor_ids,
        ),
        facet_stage,
        ablation_report: ablation_report.clone(),
        expansion_budget: recall.graph_rerank.expansion_budget.clone(),
        truncated_count: recall
            .graph_rerank
            .expansion_budget
            .truncated_candidate_count,
        blocked_reasons: recall.graph_rerank.expansion_budget.blocked_reasons.clone(),
        selected_candidate_ids: selected_candidates
            .iter()
            .map(|candidate| candidate.candidate_id.clone())
            .collect(),
        rendered_candidate_ids: rendered_candidates
            .iter()
            .map(|candidate| candidate.candidate_id.clone())
            .collect(),
        rendered_evidence_refs,
        loss_ledger,
    }
}

pub(super) fn build_eval_recall_loss_ledger(
    expected_evidence_refs: &[String],
    expanded_candidates: &[MemoryEvalRecallCandidate],
    reranked_candidates: &[MemoryEvalRecallCandidate],
    selected_candidates: &[MemoryEvalRecallCandidate],
    rendered_candidates: &[MemoryEvalRecallCandidate],
    delivery: &MemoryRecallDeliveryReport,
) -> MemoryEvalRecallLossLedger {
    let entry_limit = delivery.loss_ledger_entry_ceiling.max(1);
    let mut expanded_hit_selected_miss = Vec::new();
    let mut selected_hit_rendered_miss = Vec::new();
    let mut blocked_reasons = delivery.integrity_failures.clone();
    let mut selection_by_candidate = BTreeMap::new();
    for decision in &delivery.selection_decisions {
        if selection_by_candidate
            .insert(decision.candidate_id.as_str(), decision)
            .is_some()
        {
            blocked_reasons
                .push("loss_ledger_duplicate_selection_decision_for_candidate".to_string());
        }
    }
    let mut render_by_candidate = BTreeMap::new();
    for decision in &delivery.render_decisions {
        if render_by_candidate
            .insert(decision.candidate_id.as_str(), decision)
            .is_some()
        {
            blocked_reasons.push("loss_ledger_duplicate_render_decision_for_candidate".to_string());
        }
    }

    for evidence_ref in expected_evidence_refs {
        let expanded_matches = matching_evidence_candidates(evidence_ref, expanded_candidates);
        let reranked_matches = matching_evidence_candidates(evidence_ref, reranked_candidates);
        let selected_matches = matching_evidence_candidates(evidence_ref, selected_candidates);
        let rendered_matches = matching_evidence_candidates(evidence_ref, rendered_candidates);
        let mut selection_losses = Vec::new();
        let mut render_losses = Vec::new();
        if !expanded_matches.is_empty() && selected_matches.is_empty() {
            for candidate in &expanded_matches {
                match selection_by_candidate.get(candidate.candidate_id.as_str()) {
                    Some(decision) if !decision.selected => match decision.drop_reason {
                        Some(drop_reason) => {
                            selection_losses.push(MemoryEvalRecallCandidateSelectionLoss {
                                candidate_id: candidate.candidate_id.clone(),
                                drop_reason,
                            })
                        }
                        None => blocked_reasons.push(format!(
                            "loss_ledger_selection_drop_reason_missing:{}",
                            candidate.candidate_id
                        )),
                    },
                    _ => blocked_reasons.push(format!(
                        "loss_ledger_selection_decision_missing:{}",
                        candidate.candidate_id
                    )),
                }
            }
        }
        if !selected_matches.is_empty() && rendered_matches.is_empty() {
            for candidate in &selected_matches {
                match render_by_candidate.get(candidate.candidate_id.as_str()) {
                    Some(decision) if !decision.rendered => match decision.drop_reason {
                        Some(drop_reason) => {
                            render_losses.push(MemoryEvalRecallCandidateRenderLoss {
                                candidate_id: candidate.candidate_id.clone(),
                                drop_reason,
                            })
                        }
                        None => blocked_reasons.push(format!(
                            "loss_ledger_render_drop_reason_missing:{}",
                            candidate.candidate_id
                        )),
                    },
                    _ => blocked_reasons.push(format!(
                        "loss_ledger_render_decision_missing:{}",
                        candidate.candidate_id
                    )),
                }
            }
        }
        let entry = MemoryEvalRecallLossEntry {
            evidence_ref: evidence_ref_view(evidence_ref, MemoryPrivacyClass::PublicRuntime),
            canonical_evidence_group: canonical_recall_evidence_group(evidence_ref),
            expanded_matches,
            reranked_matches,
            selected_matches,
            rendered_matches,
            selection_losses,
            render_losses,
        };
        if !entry.expanded_matches.is_empty() && entry.selected_matches.is_empty() {
            expanded_hit_selected_miss.push(entry);
        } else if !entry.selected_matches.is_empty() && entry.rendered_matches.is_empty() {
            selected_hit_rendered_miss.push(entry);
        }
    }

    let untruncated_count = expanded_hit_selected_miss
        .len()
        .saturating_add(selected_hit_rendered_miss.len());
    expanded_hit_selected_miss.truncate(entry_limit);
    let remaining = entry_limit.saturating_sub(expanded_hit_selected_miss.len());
    selected_hit_rendered_miss.truncate(remaining);
    let selected_groups = delivery
        .selection_decisions
        .iter()
        .filter(|decision| decision.selected)
        .flat_map(|decision| decision.canonical_evidence_groups.iter().cloned())
        .filter(|group| !group.is_empty())
        .collect::<Vec<_>>();
    let rendered_groups = delivery
        .rendered_capsules
        .iter()
        .flat_map(|capsule| capsule.canonical_evidence_groups.iter().cloned())
        .filter(|group| !group.is_empty())
        .collect::<Vec<_>>();
    let expected_groups = expected_evidence_refs
        .iter()
        .map(|reference| canonical_recall_evidence_group(reference))
        .filter(|group| !group.is_empty())
        .collect::<Vec<_>>();
    let missing_selected_groups = missing_from_expected(&expected_groups, &selected_groups);
    let missing_rendered_groups = missing_from_expected(&expected_groups, &rendered_groups);

    blocked_reasons.sort();
    blocked_reasons.dedup();
    MemoryEvalRecallLossLedger {
        expanded_hit_selected_miss,
        selected_hit_rendered_miss,
        canonical_evidence_group_coverage: MemoryEvalRecallEvidenceGroupCoverage {
            duplicate_selected_group_count: duplicate_string_count(&selected_groups),
            duplicate_rendered_group_count: duplicate_string_count(&rendered_groups),
            selected_groups,
            rendered_groups,
            missing_selected_groups,
            missing_rendered_groups,
        },
        render_budget_chars: delivery.render_budget_chars,
        rendered_chars: delivery.rendered_chars,
        truncated_count: untruncated_count.saturating_sub(entry_limit),
        blocked_reasons,
    }
}

pub(super) fn matching_evidence_candidates(
    evidence_ref: &str,
    candidates: &[MemoryEvalRecallCandidate],
) -> Vec<MemoryEvalRecallStageCandidateMatch> {
    candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| {
            candidate
                .evidence_refs
                .iter()
                .any(|actual| eval_evidence_ref_matches(actual, evidence_ref))
        })
        .map(|(index, candidate)| MemoryEvalRecallStageCandidateMatch {
            candidate_id: candidate.candidate_id.clone(),
            rank: index + 1,
        })
        .collect()
}

#[cfg(test)]
mod recall_loss_ledger_candidate_binding_tests {
    use super::super::*;

    fn candidate(candidate_id: &str, evidence_ref: &str) -> MemoryEvalRecallCandidate {
        MemoryEvalRecallCandidate {
            candidate_id: candidate_id.to_string(),
            evidence_refs: vec![evidence_ref.to_string()],
            ..MemoryEvalRecallCandidate::default()
        }
    }

    #[test]
    fn rendered_miss_uses_selected_candidate_decision_when_reranked_candidates_share_group() {
        let evidence_ref = "turn:shared-group";
        let first = candidate("candidate-first", evidence_ref);
        let selected = candidate("candidate-selected", evidence_ref);
        let delivery = MemoryRecallDeliveryReport {
            loss_ledger_entry_ceiling: 8,
            selection_decisions: vec![
                MemoryRecallSelectionDecision {
                    owner_ref: None,
                    candidate_id: first.candidate_id.clone(),
                    canonical_evidence_groups: vec![canonical_recall_evidence_group(evidence_ref)],
                    evidence_family_groups: Vec::new(),
                    renderable_evidence_groups: Vec::new(),
                    selected: false,
                    drop_reason: Some(MemoryRecallSelectionDropReason::DuplicateEvidenceGroup),
                },
                MemoryRecallSelectionDecision {
                    owner_ref: None,
                    candidate_id: selected.candidate_id.clone(),
                    canonical_evidence_groups: vec![canonical_recall_evidence_group(evidence_ref)],
                    evidence_family_groups: Vec::new(),
                    renderable_evidence_groups: vec![canonical_recall_evidence_group(evidence_ref)],
                    selected: true,
                    drop_reason: None,
                },
            ],
            render_decisions: vec![MemoryRecallRenderDecision {
                candidate_id: selected.candidate_id.clone(),
                rendered: false,
                drop_reason: Some(MemoryRecallRenderDropReason::RenderBudgetExhausted),
            }],
            ..MemoryRecallDeliveryReport::default()
        };

        let ledger = build_eval_recall_loss_ledger(
            &[evidence_ref.to_string()],
            &[first.clone(), selected.clone()],
            &[first, selected.clone()],
            &[selected],
            &[],
            &delivery,
        );

        assert!(ledger.expanded_hit_selected_miss.is_empty());
        assert_eq!(ledger.selected_hit_rendered_miss.len(), 1);
        assert_eq!(
            ledger.selected_hit_rendered_miss[0].reranked_matches,
            vec![
                MemoryEvalRecallStageCandidateMatch {
                    candidate_id: "candidate-first".to_string(),
                    rank: 1,
                },
                MemoryEvalRecallStageCandidateMatch {
                    candidate_id: "candidate-selected".to_string(),
                    rank: 2,
                },
            ]
        );
        assert_eq!(
            ledger.selected_hit_rendered_miss[0].render_losses,
            vec![MemoryEvalRecallCandidateRenderLoss {
                candidate_id: "candidate-selected".to_string(),
                drop_reason: MemoryRecallRenderDropReason::RenderBudgetExhausted,
            }]
        );
        assert!(ledger.blocked_reasons.is_empty());
    }
}

pub(super) fn duplicate_string_count(values: &[String]) -> usize {
    let unique = values.iter().collect::<BTreeSet<_>>().len();
    values.len().saturating_sub(unique)
}

pub(super) fn recall_render_drop_reason_label(
    reason: MemoryRecallRenderDropReason,
) -> &'static str {
    match reason {
        MemoryRecallRenderDropReason::CapsuleBudgetExhausted => "capsule_budget_exhausted",
        MemoryRecallRenderDropReason::CitationMissing => "citation_missing",
        MemoryRecallRenderDropReason::DuplicateCapsuleGroup => "duplicate_capsule_group",
        MemoryRecallRenderDropReason::OwnerRecordUnavailable => "owner_record_unavailable",
        MemoryRecallRenderDropReason::PrivateRawRedacted => "private_raw_redacted",
        MemoryRecallRenderDropReason::RenderBudgetExhausted => "render_budget_exhausted",
    }
}

pub(super) fn build_eval_recall_facet_stage_diagnostics(
    recall: &MemoryRecallReport,
    miss_after_expanded: bool,
    expanded_missing_evidence_refs: Vec<String>,
    rendered_candidate_count: usize,
) -> MemoryEvalRecallFacetStageDiagnostics {
    let mut blocked_reasons = recall.facet_index_report.failures.clone();
    if recall.facet_index_report.report_only {
        blocked_reasons.push("memory_facet_report_only".to_string());
    }
    if !recall.facet_index_report.used {
        blocked_reasons.push("memory_facet_stage_not_used".to_string());
    }
    blocked_reasons.sort();
    blocked_reasons.dedup();

    MemoryEvalRecallFacetStageDiagnostics {
        used: recall.facet_index_report.used,
        report_only: recall.facet_index_report.report_only,
        miss_after_expanded,
        expanded_missing_evidence_refs,
        exact_facet_candidate_ids: recall.facet_index_report.exact_facet_candidate_ids.clone(),
        expanded_facet_candidate_ids: recall
            .facet_index_report
            .expanded_facet_candidate_ids
            .clone(),
        source_candidate_count: recall.facet_index_report.source_candidate_count,
        matched_source_candidate_count: recall.facet_index_report.matched_source_candidate_count,
        rendered_candidate_count,
        blocked_reasons,
    }
}

pub(super) fn eval_recall_ablation_delivery_contribution_proven(
    expected_evidence_refs: &[String],
    baseline_selected_candidates: &[MemoryEvalRecallCandidate],
    baseline_rendered_candidates: &[MemoryEvalRecallCandidate],
    off_selected_candidates: &[MemoryEvalRecallCandidate],
    off_rendered_candidates: &[MemoryEvalRecallCandidate],
) -> bool {
    if expected_evidence_refs.is_empty() {
        return false;
    }
    let (baseline_selected_count, baseline_selected_all_hit) =
        eval_recall_evidence_hit_score(expected_evidence_refs, baseline_selected_candidates);
    let (baseline_rendered_count, baseline_rendered_all_hit) =
        eval_recall_evidence_hit_score(expected_evidence_refs, baseline_rendered_candidates);
    let (off_selected_count, off_selected_all_hit) =
        eval_recall_evidence_hit_score(expected_evidence_refs, off_selected_candidates);
    let (off_rendered_count, off_rendered_all_hit) =
        eval_recall_evidence_hit_score(expected_evidence_refs, off_rendered_candidates);

    baseline_selected_count > off_selected_count
        || baseline_rendered_count > off_rendered_count
        || (baseline_selected_all_hit && !off_selected_all_hit)
        || (baseline_rendered_all_hit && !off_rendered_all_hit)
}

pub(super) fn eval_recall_evidence_hit_score(
    expected_evidence_refs: &[String],
    candidates: &[MemoryEvalRecallCandidate],
) -> (usize, bool) {
    let matched =
        matched_evidence_for_k(expected_evidence_refs, candidates, candidates.len().max(1));
    let all_hit = !expected_evidence_refs.is_empty()
        && missing_from_expected(expected_evidence_refs, &matched).is_empty();
    (matched.len(), all_hit)
}

pub(super) fn eval_recall_ablation_delivery_affected_candidate_count(
    baseline_selected_candidates: &[MemoryEvalRecallCandidate],
    baseline_rendered_candidates: &[MemoryEvalRecallCandidate],
    off_selected_candidates: &[MemoryEvalRecallCandidate],
    off_rendered_candidates: &[MemoryEvalRecallCandidate],
) -> usize {
    let baseline_selected =
        eval_recall_candidate_evidence_groups_by_id(baseline_selected_candidates);
    let baseline_rendered =
        eval_recall_candidate_evidence_groups_by_id(baseline_rendered_candidates);
    let off_selected = eval_recall_candidate_evidence_groups_by_id(off_selected_candidates);
    let off_rendered = eval_recall_candidate_evidence_groups_by_id(off_rendered_candidates);
    let mut candidate_ids = BTreeSet::new();
    candidate_ids.extend(baseline_selected.keys().cloned());
    candidate_ids.extend(baseline_rendered.keys().cloned());
    candidate_ids.extend(off_selected.keys().cloned());
    candidate_ids.extend(off_rendered.keys().cloned());

    candidate_ids
        .into_iter()
        .filter(|candidate_id| {
            baseline_selected.get(candidate_id) != off_selected.get(candidate_id)
                || baseline_rendered.get(candidate_id) != off_rendered.get(candidate_id)
        })
        .count()
}

pub(super) fn eval_recall_candidate_evidence_groups_by_id(
    candidates: &[MemoryEvalRecallCandidate],
) -> BTreeMap<String, BTreeSet<String>> {
    let mut groups_by_id = BTreeMap::<String, BTreeSet<String>>::new();
    for candidate in candidates {
        groups_by_id
            .entry(candidate.candidate_id.clone())
            .or_default()
            .extend(
                candidate
                    .evidence_refs
                    .iter()
                    .map(|reference| canonical_recall_evidence_group(reference))
                    .filter(|group| !group.is_empty()),
            );
    }
    groups_by_id
}

pub(super) fn signed_count_delta(baseline: usize, off_run: usize) -> i64 {
    let baseline = i64::try_from(baseline).unwrap_or(i64::MAX);
    let off_run = i64::try_from(off_run).unwrap_or(i64::MAX);
    baseline.saturating_sub(off_run)
}

pub(super) fn evidence_rank_in_candidates(
    evidence_ref: &str,
    candidates: &[MemoryEvalRecallCandidate],
) -> Option<usize> {
    candidates
        .iter()
        .position(|candidate| {
            candidate
                .evidence_refs
                .iter()
                .any(|actual| eval_evidence_ref_matches(actual, evidence_ref))
        })
        .map(|index| index + 1)
}

pub(super) fn graph_distance_to_gold(
    expected_evidence_refs: &[String],
    source_candidates: &[MemoryEvalRecallCandidate],
    graph_anchor_candidates: &[MemoryEvalRecallCandidate],
    expanded_candidates: &[MemoryEvalRecallCandidate],
    graph_neighbor_ids: &[String],
) -> Vec<MemoryEvalRecallGraphDistanceToGold> {
    let mut distances = Vec::new();
    for candidate in expanded_candidates {
        for evidence_ref in expected_evidence_refs {
            if !candidate
                .evidence_refs
                .iter()
                .any(|actual| eval_evidence_ref_matches(actual, evidence_ref))
            {
                continue;
            }
            distances.push(MemoryEvalRecallGraphDistanceToGold {
                candidate_id: candidate.candidate_id.clone(),
                evidence_ref: evidence_ref.clone(),
                distance: graph_candidate_distance(
                    candidate,
                    source_candidates,
                    graph_anchor_candidates,
                    graph_neighbor_ids,
                ),
            });
        }
    }
    distances
}

pub(super) fn graph_candidate_distance(
    candidate: &MemoryEvalRecallCandidate,
    source_candidates: &[MemoryEvalRecallCandidate],
    graph_anchor_candidates: &[MemoryEvalRecallCandidate],
    graph_neighbor_ids: &[String],
) -> Option<u8> {
    if source_candidates
        .iter()
        .any(|source| source.candidate_id == candidate.candidate_id)
    {
        Some(0)
    } else if graph_neighbor_ids
        .iter()
        .any(|neighbor| neighbor == &candidate.candidate_id)
        || candidate.graph_neighbor_ids.iter().any(|neighbor| {
            graph_anchor_candidates
                .iter()
                .any(|anchor| anchor.candidate_id == *neighbor)
        })
    {
        Some(1)
    } else {
        None
    }
}

pub(super) fn build_eval_recall_candidate(
    candidate_id: &str,
    recall: &MemoryRecallReport,
    include_graph_neighbors: bool,
    include_score_breakdown: bool,
) -> MemoryEvalRecallCandidate {
    let node = recall
        .compact_graph
        .nodes
        .iter()
        .find(|node| node.node_id == candidate_id);
    let evidence_refs = recall
        .delivery_report
        .selection_decisions
        .iter()
        .find(|decision| decision.candidate_id == candidate_id)
        .map(|decision| decision.canonical_evidence_groups.clone())
        .filter(|groups| !groups.is_empty())
        .or_else(|| {
            recall
                .graph_candidate_evidence_ref_index
                .iter()
                .find(|entry| entry.candidate_id == candidate_id)
                .map(|entry| entry.evidence_refs.clone())
        })
        .or_else(|| node.map(|node| node.evidence_refs.clone()))
        .unwrap_or_default();
    let graph_neighbor_ids = if include_graph_neighbors {
        recall
            .compact_graph
            .edges
            .iter()
            .filter_map(|edge| {
                if edge.from_node_id == candidate_id {
                    Some(edge.to_node_id.clone())
                } else if edge.to_node_id == candidate_id {
                    Some(edge.from_node_id.clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let score_breakdown = if include_score_breakdown {
        recall
            .graph_rerank
            .score_breakdown
            .iter()
            .find(|score| score.candidate_id == candidate_id)
            .cloned()
            .unwrap_or_else(|| GraphRecallCandidateScore {
                candidate_id: candidate_id.to_string(),
                ..GraphRecallCandidateScore::default()
            })
    } else {
        GraphRecallCandidateScore {
            candidate_id: candidate_id.to_string(),
            ..GraphRecallCandidateScore::default()
        }
    };
    MemoryEvalRecallCandidate {
        candidate_id: candidate_id.to_string(),
        source: evidence_refs
            .first()
            .cloned()
            .unwrap_or_else(|| "unknown".to_string()),
        evidence_refs,
        graph_neighbor_ids,
        score_breakdown,
    }
}

pub(super) fn build_eval_recall_metrics(
    request: &MemoryEvalRecallRequest,
    source_candidate_count: usize,
    expanded_candidate_count: usize,
    selected_candidate_count: usize,
    rendered_candidate_count: usize,
    reranked_candidates: &[MemoryEvalRecallCandidate],
) -> MemoryEvalRecallMetrics {
    let expected_evidence_refs = request
        .benchmark_context
        .as_ref()
        .map(|context| context.expected_evidence_refs.as_slice())
        .unwrap_or(&[]);
    let recall_at_k = [5_usize, 10, 20, 50]
        .into_iter()
        .map(|k| {
            let matched_evidence_refs =
                matched_evidence_for_k(expected_evidence_refs, reranked_candidates, k);
            let missing_evidence_refs =
                missing_from_expected(expected_evidence_refs, &matched_evidence_refs);
            MemoryEvalRecallAtK {
                k,
                any_evidence_hit: !matched_evidence_refs.is_empty(),
                all_evidence_hit: !expected_evidence_refs.is_empty()
                    && missing_evidence_refs.is_empty(),
                matched_evidence_refs,
                missing_evidence_refs,
            }
        })
        .collect::<Vec<_>>();
    let requested_matched = matched_evidence_for_k(
        expected_evidence_refs,
        reranked_candidates,
        request.k.max(1),
    );
    let requested_missing = missing_from_expected(expected_evidence_refs, &requested_matched);

    MemoryEvalRecallMetrics {
        requested_k: request.k.max(1),
        source_candidate_count,
        expanded_candidate_count,
        selected_candidate_count,
        rendered_candidate_count,
        expected_evidence_count: expected_evidence_refs.len(),
        recall_at_k,
        any_evidence_hit: !requested_matched.is_empty(),
        all_evidence_hit: !expected_evidence_refs.is_empty() && requested_missing.is_empty(),
        mrr_bps: mean_reciprocal_rank_bps(expected_evidence_refs, reranked_candidates),
        question_type: request
            .benchmark_context
            .as_ref()
            .map(|context| context.question_type.clone())
            .unwrap_or_default(),
    }
}

pub(super) fn canonicalize_eval_benchmark_context(
    context: &MemoryEvalRecallBenchmarkContext,
) -> MemoryEvalRecallBenchmarkContext {
    let mut expected_evidence_refs = context
        .expected_evidence_refs
        .iter()
        .map(|reference| canonical_recall_evidence_group(reference))
        .filter(|reference| !reference.is_empty())
        .collect::<Vec<_>>();
    expected_evidence_refs.sort();
    expected_evidence_refs.dedup();
    MemoryEvalRecallBenchmarkContext {
        suite: context.suite.clone(),
        question_id: context.question_id.clone(),
        question_type: if expected_evidence_refs.is_empty() {
            "no_gold".to_string()
        } else {
            context.question_type.clone()
        },
        expected_evidence_refs,
    }
}

pub(super) fn matched_evidence_for_k(
    expected_evidence_refs: &[String],
    candidates: &[MemoryEvalRecallCandidate],
    k: usize,
) -> Vec<String> {
    let gold_groups = expected_evidence_refs
        .iter()
        .map(|reference| canonical_recall_evidence_group(reference))
        .filter(|group| !group.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let mut groups_by_candidate = BTreeMap::<String, BTreeSet<String>>::new();
    for candidate in candidates.iter().take(k) {
        if candidate.candidate_id.trim().is_empty() {
            continue;
        }
        groups_by_candidate
            .entry(candidate.candidate_id.clone())
            .or_default()
            .extend(
                candidate
                    .evidence_refs
                    .iter()
                    .map(|reference| canonical_recall_evidence_group(reference))
                    .filter(|group| !group.is_empty()),
            );
    }
    let candidates = groups_by_candidate.into_iter().collect::<Vec<_>>();
    let mut owner_by_gold = vec![None; gold_groups.len()];
    for candidate_index in 0..candidates.len() {
        let mut visited_gold = vec![false; gold_groups.len()];
        augment_eval_gold_match(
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
        .filter_map(|(gold_index, owner)| owner.map(|_| gold_groups[gold_index].clone()))
        .collect()
}

pub(super) fn augment_eval_gold_match(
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
            augment_eval_gold_match(owner, candidates, gold_groups, owner_by_gold, visited_gold)
        }) {
            owner_by_gold[gold_index] = Some(candidate_index);
            return true;
        }
    }
    false
}

pub(super) fn missing_evidence_for_k(
    expected_evidence_refs: &[String],
    candidates: &[MemoryEvalRecallCandidate],
    k: usize,
) -> Vec<String> {
    let matched = matched_evidence_for_k(expected_evidence_refs, candidates, k);
    missing_from_expected(expected_evidence_refs, &matched)
}

pub(super) fn missing_from_expected(
    expected_evidence_refs: &[String],
    matched: &[String],
) -> Vec<String> {
    expected_evidence_refs
        .iter()
        .filter(|expected| {
            !matched
                .iter()
                .any(|item| eval_evidence_ref_matches(item, expected))
        })
        .cloned()
        .collect()
}

pub(super) fn mean_reciprocal_rank_bps(
    expected_evidence_refs: &[String],
    candidates: &[MemoryEvalRecallCandidate],
) -> u32 {
    if expected_evidence_refs.is_empty() {
        return 0;
    }
    candidates
        .iter()
        .position(|candidate| {
            candidate.evidence_refs.iter().any(|actual| {
                expected_evidence_refs
                    .iter()
                    .any(|expected| eval_evidence_ref_matches(actual, expected))
            })
        })
        .map(|index| 10_000_u32 / (index as u32 + 1))
        .unwrap_or(0)
}

pub(super) fn eval_evidence_ref_matches(actual: &str, expected: &str) -> bool {
    let actual_group = canonical_recall_evidence_group(actual);
    let expected_group = canonical_recall_evidence_group(expected);
    !actual_group.is_empty() && actual_group == expected_group
}

pub(super) fn render_eval_recall_block_preview(
    capsules: &[MemoryRenderedEvidenceCapsule],
) -> String {
    capsules
        .iter()
        .map(|capsule| {
            format!(
                "{} [{}]\n{}",
                capsule.candidate_id,
                capsule.visible_evidence_refs.join(","),
                capsule.content
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) struct TemporalMemoryGraphPlannedMutations {
    pub(super) mutations: Vec<StoreMutation>,
    pub(super) index_count: usize,
    pub(super) manifest_generation: u64,
    pub(super) graph_revision: String,
    pub(super) scope_digest: String,
}

pub(super) fn evidence_document_put_mutation(
    document: &GovernedEvidenceDocument,
) -> Result<StoreMutation> {
    Ok(StoreMutation::PutJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
        key: document.physical_key.clone(),
        value: serde_json::to_value(document)
            .map_err(|error| Error::config("evidence_document_write", error.to_string()))?,
        event_kind: MemoryStoreEventKind::MemoryWrite,
        plane: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
        record_key: document.document_id.clone(),
    })
}

pub(super) fn evidence_source_ref_put_mutation(
    document: &GovernedEvidenceDocument,
) -> Result<StoreMutation> {
    let source_ref = governed_evidence_source_ref_from_document(document)?;
    Ok(StoreMutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
        key: source_ref.physical_key.clone(),
        value: serde_json::to_value(&source_ref)
            .map_err(|error| Error::config("evidence_source_ref_write", error.to_string()))?,
        event_kind: MemoryStoreEventKind::MemoryWrite,
        plane: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
        record_key: source_ref.owner_ref.owner_id,
    })
}

pub(super) fn temporal_memory_graph_plan_mutations(
    graph_plan: &MemoryGraphWritePlan,
    persistence: &MemoryGraphPersistencePlan,
    previous: Option<&LoadedMemoryGraphClosure>,
) -> Result<TemporalMemoryGraphPlannedMutations> {
    let manifest = persistence
        .scope_manifest
        .as_ref()
        .ok_or_else(|| Error::config("memory_graph_persistence_plan", "scope manifest missing"))?;
    let revision = persistence.revision.as_ref().ok_or_else(|| {
        Error::config("memory_graph_persistence_plan", "revision document missing")
    })?;
    let mut mutations = Vec::new();
    let node_memberships = persistence
        .node_memberships
        .iter()
        .map(|membership| (membership.node_id.as_str(), membership))
        .collect::<BTreeMap<_, _>>();
    let edge_memberships = persistence
        .edge_memberships
        .iter()
        .map(|membership| (membership.edge_id.as_str(), membership))
        .collect::<BTreeMap<_, _>>();
    let backlink_memberships = persistence
        .backlink_memberships
        .iter()
        .map(|membership| (membership.backlink_key.as_str(), membership))
        .collect::<BTreeMap<_, _>>();

    for node in &graph_plan.nodes {
        let membership = node_memberships.get(node.node_id.as_str()).ok_or_else(|| {
            Error::config("memory_graph_persistence_plan", "node membership missing")
        })?;
        mutations.push(graph_put_json(
            MEMORY_GRAPH_NODE_NAMESPACE,
            &membership.document_key,
            node,
            "memory_graph_node",
        )?);
    }
    for edge in &graph_plan.edges {
        let membership = edge_memberships.get(edge.edge_id.as_str()).ok_or_else(|| {
            Error::config("memory_graph_persistence_plan", "edge membership missing")
        })?;
        mutations.push(graph_put_json(
            MEMORY_GRAPH_EDGE_NAMESPACE,
            &membership.document_key,
            edge,
            "memory_graph_edge",
        )?);
    }
    for backlink in &graph_plan.backlinks {
        let backlink_key = memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id);
        let membership = backlink_memberships
            .get(backlink_key.as_str())
            .ok_or_else(|| {
                Error::config(
                    "memory_graph_persistence_plan",
                    "backlink membership missing",
                )
            })?;
        mutations.push(graph_put_json(
            MEMORY_GRAPH_BACKLINK_NAMESPACE,
            &membership.document_key,
            backlink,
            "memory_graph_backlink",
        )?);
    }
    for membership in &persistence.node_memberships {
        mutations.push(graph_put_json(
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            &membership.membership_key,
            membership,
            "memory_graph_node_membership",
        )?);
    }
    for membership in &persistence.edge_memberships {
        mutations.push(graph_put_json(
            MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            &membership.membership_key,
            membership,
            "memory_graph_edge_membership",
        )?);
    }
    for membership in &persistence.backlink_memberships {
        mutations.push(graph_put_json(
            MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            &membership.membership_key,
            membership,
            "memory_graph_backlink_membership",
        )?);
    }
    for index in &persistence.recall_indexes {
        mutations.push(graph_put_json(
            MEMORY_GRAPH_INDEX_NAMESPACE,
            &index.index_key,
            index,
            "memory_graph_index",
        )?);
    }
    mutations.push(graph_put_json(
        MEMORY_GRAPH_REVISION_NAMESPACE,
        &revision.revision_key,
        revision,
        "memory_graph_revision",
    )?);
    mutations.push(graph_put_json(
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        &memory_graph_scope_manifest_key(&manifest.memory_space_id, &manifest.mounted_subject_id),
        manifest,
        "memory_graph_manifest",
    )?);

    if let Some(previous) = previous {
        let replacement_addresses = mutations
            .iter()
            .filter_map(|mutation| match mutation {
                StoreMutation::PutJson { namespace, key, .. } => {
                    Some((namespace.clone(), key.clone()))
                }
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        let mut stale_deletes = memory_graph_closure_delete_mutations(previous);
        stale_deletes.retain(|mutation| match mutation {
            StoreMutation::DeleteJson { namespace, key, .. } => {
                !replacement_addresses.contains(&(namespace.clone(), key.clone()))
            }
            _ => true,
        });
        stale_deletes.extend(mutations);
        mutations = stale_deletes;
    }

    Ok(TemporalMemoryGraphPlannedMutations {
        mutations,
        index_count: persistence.recall_indexes.len(),
        manifest_generation: manifest.manifest_generation,
        graph_revision: manifest.graph_revision.clone(),
        scope_digest: manifest.scope_digest.clone(),
    })
}

pub(super) const MEMORY_GRAPH_NODE_NAMESPACE: &str = "memory_graph_nodes";

pub(super) const MEMORY_GRAPH_EDGE_NAMESPACE: &str = "memory_graph_edges";

pub(super) const MEMORY_GRAPH_BACKLINK_NAMESPACE: &str = "memory_graph_backlinks";

pub(super) const MEMORY_GRAPH_INDEX_NAMESPACE: &str = "memory_graph_indexes";

pub(super) const MEMORY_GRAPH_REVISION_NAMESPACE: &str = "memory_graph_revisions";

pub(super) const MEMORY_GRAPH_MANIFEST_NAMESPACE: &str = "memory_graph_manifests";

pub(super) const MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE: &str = "memory_graph_node_memberships";

pub(super) const MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE: &str = "memory_graph_edge_memberships";

pub(super) const MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE: &str =
    "memory_graph_backlink_memberships";

pub(super) fn graph_put_json<T: serde::Serialize>(
    namespace: &str,
    key: &str,
    value: &T,
    record_key: &str,
) -> Result<StoreMutation> {
    Ok(StoreMutation::PutJson {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value: serde_json::to_value(value)
            .map_err(|error| Error::config("memory_graph_serialize", error.to_string()))?,
        event_kind: MemoryStoreEventKind::MemoryWrite,
        plane: "memory_graph".to_string(),
        record_key: record_key.to_string(),
    })
}

pub(super) fn graph_delete_json(namespace: &str, key: &str, record_key: &str) -> StoreMutation {
    StoreMutation::DeleteJson {
        namespace: namespace.to_string(),
        key: key.to_string(),
        event_kind: MemoryStoreEventKind::MemoryDelete,
        plane: "memory_graph".to_string(),
        record_key: record_key.to_string(),
    }
}

pub(super) fn memory_graph_manifest_precondition(
    manifest: Option<&MemoryGraphScopeManifest>,
    memory_space_id: &str,
    mounted_subject_id: &str,
) -> Result<StoreJsonPrecondition> {
    let namespace = MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string();
    let key = memory_graph_scope_manifest_key(memory_space_id, mounted_subject_id);
    match manifest {
        Some(manifest) => Ok(StoreJsonPrecondition::Exact {
            namespace,
            key,
            value: serde_json::to_value(manifest).map_err(|error| {
                Error::config("memory_graph_manifest_precondition", error.to_string())
            })?,
        }),
        None => Ok(StoreJsonPrecondition::Absent { namespace, key }),
    }
}

pub(super) fn memory_graph_closure_preconditions(
    closure: Option<&LoadedMemoryGraphClosure>,
    memory_space_id: &str,
    mounted_subject_id: &str,
) -> Result<Vec<StoreJsonPrecondition>> {
    let mut preconditions = vec![memory_graph_manifest_precondition(
        closure.map(|closure| &closure.manifest),
        memory_space_id,
        mounted_subject_id,
    )?];
    if let Some(closure) = closure {
        for membership in &closure.node_memberships {
            preconditions.push(StoreJsonPrecondition::Exact {
                namespace: MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE.to_string(),
                key: membership.membership_key.clone(),
                value: serde_json::to_value(membership).map_err(|error| {
                    Error::config("memory_graph_membership_precondition", error.to_string())
                })?,
            });
        }
    }
    Ok(preconditions)
}

pub(super) fn memory_graph_closure_delete_mutations(
    closure: &LoadedMemoryGraphClosure,
) -> Vec<StoreMutation> {
    let mut mutations = Vec::new();
    mutations.extend(closure.node_memberships.iter().map(|membership| {
        graph_delete_json(
            MEMORY_GRAPH_NODE_NAMESPACE,
            &membership.document_key,
            "memory_graph_node",
        )
    }));
    mutations.extend(closure.edge_memberships.iter().map(|membership| {
        graph_delete_json(
            MEMORY_GRAPH_EDGE_NAMESPACE,
            &membership.document_key,
            "memory_graph_edge",
        )
    }));
    mutations.extend(closure.backlink_memberships.iter().map(|membership| {
        graph_delete_json(
            MEMORY_GRAPH_BACKLINK_NAMESPACE,
            &membership.document_key,
            "memory_graph_backlink",
        )
    }));
    mutations.extend(closure.indexes.iter().map(|index| {
        graph_delete_json(
            MEMORY_GRAPH_INDEX_NAMESPACE,
            &index.index_key,
            "memory_graph_index",
        )
    }));
    mutations.extend(closure.node_memberships.iter().map(|membership| {
        graph_delete_json(
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            &membership.membership_key,
            "memory_graph_node_membership",
        )
    }));
    mutations.extend(closure.edge_memberships.iter().map(|membership| {
        graph_delete_json(
            MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            &membership.membership_key,
            "memory_graph_edge_membership",
        )
    }));
    mutations.extend(closure.backlink_memberships.iter().map(|membership| {
        graph_delete_json(
            MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            &membership.membership_key,
            "memory_graph_backlink_membership",
        )
    }));
    mutations.push(graph_delete_json(
        MEMORY_GRAPH_REVISION_NAMESPACE,
        &closure.revision.revision_key,
        "memory_graph_revision",
    ));
    mutations.push(graph_delete_json(
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        &memory_graph_scope_manifest_key(
            &closure.manifest.memory_space_id,
            &closure.manifest.mounted_subject_id,
        ),
        "memory_graph_manifest",
    ));
    mutations
}

pub(super) fn first_non_empty<'a>(values: &[&'a str]) -> &'a str {
    values
        .iter()
        .find_map(|value| {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        })
        .unwrap_or("")
}

pub(super) fn delivered_task_learning_selections(
    source: &str,
    bindings: &[bm_core::task_execution::TaskRecallEntryBinding],
    envelope: &LLMRuntimeProjectionEnvelope,
    rendered: &str,
    render_max_chars: usize,
) -> Vec<bm_core::memory::TaskLearningSelectionV1> {
    let mut blocks = envelope
        .governed_memory_evidence
        .iter()
        .chain(envelope.procedural_evidence.iter())
        .filter(|block| block.source_id == "task_recall");
    let Some(block) = blocks.next() else {
        return Vec::new();
    };
    if blocks.next().is_some() || block.protected {
        return Vec::new();
    }
    let (deterministic, spans) =
        render_bounded_llm_runtime_projection_envelope_with_spans(envelope, render_max_chars);
    if rendered != deterministic
        || projection_visible_source_span(rendered, &spans, block).is_none()
    {
        return Vec::new();
    }
    let canonical = compact_runtime_projection_content(source, usize::MAX);
    if !canonical.starts_with(&block.content) {
        return Vec::new();
    }
    let mut cursor = 0;
    let mut selected = Vec::new();
    for entry in bindings {
        let Some(offset) = canonical[cursor..].find(&entry.rendered_text) else {
            return Vec::new();
        };
        let end = cursor + offset + entry.rendered_text.len();
        cursor = end;
        if end <= block.content.len() {
            selected.push(bm_core::memory::TaskLearningSelectionV1 {
                learning_id: entry.learning_id.clone(),
                learning_digest: entry.learning_digest.clone(),
            });
        }
    }
    selected
}

#[cfg(test)]
mod procedural_final_delivery_tests {
    use super::super::*;

    #[test]
    fn identical_task_lines_do_not_sign_the_budget_dropped_owner() {
        let line = "- [procedure / repair / run] Inspect outputs (why: exact; route=runtime_skill)";
        let bindings = ["learning-first", "learning-dropped"].map(|id| {
            bm_core::task_execution::TaskRecallEntryBinding {
                learning_id: id.to_string(),
                learning_digest: sha256_field_digest(&[id.as_bytes()]),
                rendered_text: line.to_string(),
            }
        });
        let source = format!("{line}\n{line}");
        let mut envelope = LLMRuntimeProjectionEnvelope::default();
        let block = RuntimeProjectionSourceBlock {
            owner_ref: None,
            source_id: "task_recall".into(),
            role: "program_evidence".into(),
            content: line.into(),
            evidence_refs: vec![],
            protected: false,
            shared_fact_surface_allowed: false,
        };
        envelope.governed_memory_evidence.push(block);
        let rendered = render_llm_runtime_projection_envelope(&envelope);
        let selected =
            delivered_task_learning_selections(&source, &bindings, &envelope, &rendered, 4096);
        assert_eq!(
            selected
                .iter()
                .map(|item| item.learning_id.as_str())
                .collect::<Vec<_>>(),
            vec!["learning-first"]
        );
    }
}

pub(super) fn canonicalize_procedural_selections(
    receipt: &mut bm_core::memory::MemoryTurnProjectionReceiptV2,
) -> Result<()> {
    fn sort<T: Serialize + Clone>(values: &mut Vec<T>) -> Result<()> {
        let mut encoded = values
            .iter()
            .map(|value| {
                serde_json::to_vec(value)
                    .map(|bytes| (bytes, value.clone()))
                    .map_err(|error| {
                        Error::config("procedural_selection_canonical", error.to_string())
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        encoded.sort_by(|left, right| left.0.cmp(&right.0));
        if encoded.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(Error::config(
                "procedural_selection_canonical",
                "duplicate delivered owner binding",
            ));
        }
        *values = encoded.into_iter().map(|(_, value)| value).collect();
        Ok(())
    }
    sort(&mut receipt.standard_agent_skills)?;
    sort(&mut receipt.runtime_skills)?;
    sort(&mut receipt.task_learnings)?;
    sort(&mut receipt.agent_tool_experiences)
}

pub(super) fn projection_id(runtime: &MemoryRuntime, request: &MemoryProjectionRequest) -> String {
    let seed = format!(
        "{}:{}:{}:{}:{:?}:{}",
        runtime.config.memory_space_id,
        runtime.config.scope.channel,
        runtime.config.scope.chat_id,
        request.user_query,
        request.binding,
        runtime.config.scoped_runtime.mounted_subject_id,
    );
    format!("projection-{:016x}", fnv1a64(seed.as_bytes()))
}

pub(super) fn projection_source_audits(
    context: &crate::PromptMemoryContext,
    agent_skill_registry: &AgentSkillRegistrySnapshot,
    agent_tool_registries: &[AgentToolRegistrySnapshot],
    runtime_projection: &LLMRuntimeProjectionEnvelope,
    recall_delivery_report: &MemoryRecallDeliveryReport,
) -> Vec<MemoryProjectionSourceAudit> {
    let delivery_selected_ids = recall_delivery_report
        .selection_decisions
        .iter()
        .filter(|decision| decision.selected)
        .map(|decision| decision.candidate_id.clone())
        .collect::<Vec<_>>();
    let delivery_selected_empty = delivery_selected_ids.is_empty();
    let mut sources = vec![
        MemoryProjectionSourceAudit {
            plane: "shared_factual".to_string(),
            backend: "p7_governed_recall_delivery".to_string(),
            candidate_count: recall_delivery_report.selection_decisions.len(),
            selected_count: delivery_selected_ids.len(),
            selected_ids: delivery_selected_ids,
            miss_reason: delivery_selected_empty
                .then(|| "no_projection_selected_recall_candidate".to_string()),
        },
        projection_source_audit(&context.continuity_capsule_report),
        projection_source_audit(&context.archive_recall_report),
        projection_source_audit(&context.runtime_skill_recall_report),
    ];
    if let Some(report) = context.task_recall_report.as_ref() {
        sources.push(projection_source_audit(report));
    }
    let agent_skill_report = agent_skill_registry.report();
    let selected_ids = runtime_projection
        .agent_skill_hints
        .iter()
        .map(|hint| hint.package_id.clone())
        .collect::<Vec<_>>();
    sources.push(MemoryProjectionSourceAudit {
        plane: "agent_skill".to_string(),
        backend: "host_directory_read_only".to_string(),
        candidate_count: agent_skill_report.active_packages,
        selected_count: selected_ids.len(),
        selected_ids,
        miss_reason: if runtime_projection.agent_skill_hints.is_empty()
            && agent_skill_report.active_packages > 0
        {
            Some("no_agent_skill_recall_match".to_string())
        } else if agent_skill_report.active_packages == 0 {
            Some("agent_skill_directory_empty_or_not_mounted".to_string())
        } else {
            None
        },
    });
    let agent_tool_candidate_count = agent_tool_registries
        .iter()
        .map(|registry| registry.tools.len())
        .sum::<usize>();
    let agent_tool_selected_ids = runtime_projection
        .agent_tool_hints
        .iter()
        .map(|hint| format!("{}:{}", hint.registry_id, hint.tool_id))
        .collect::<Vec<_>>();
    sources.push(MemoryProjectionSourceAudit {
        plane: "agent_tool_experience".to_string(),
        backend: "host_registry_experience_only".to_string(),
        candidate_count: agent_tool_candidate_count,
        selected_count: agent_tool_selected_ids.len(),
        selected_ids: agent_tool_selected_ids,
        miss_reason: if runtime_projection.agent_tool_hints.is_empty()
            && agent_tool_candidate_count > 0
        {
            Some("no_governed_tool_experience".to_string())
        } else if agent_tool_candidate_count == 0 {
            Some("agent_tool_registry_empty_or_not_registered".to_string())
        } else {
            None
        },
    });
    sources
}

pub(super) fn projection_source_audit(
    report: &RecallSelectionReport,
) -> MemoryProjectionSourceAudit {
    MemoryProjectionSourceAudit {
        plane: report.plane.label().to_string(),
        backend: report.backend.clone(),
        candidate_count: report.candidate_count,
        selected_count: report.selected_count,
        selected_ids: report.selected_ids.clone(),
        miss_reason: report.miss_reason.clone(),
    }
}

pub(super) fn projection_section_audits(
    runtime_projection: &LLMRuntimeProjectionEnvelope,
) -> Vec<MemoryProjectionSectionAudit> {
    runtime_projection
        .section_names
        .iter()
        .map(|name| MemoryProjectionSectionAudit {
            name: name.clone(),
            chars: runtime_projection_section_chars(runtime_projection, name),
            included: ![
                "expression_guidance",
                "protected_private_runtime_context",
                "user_local_time",
            ]
            .contains(&name.as_str())
                || runtime_projection_section_chars(runtime_projection, name) > 0,
        })
        .collect()
}

pub(super) fn runtime_projection_section_chars(
    runtime_projection: &LLMRuntimeProjectionEnvelope,
    name: &str,
) -> usize {
    match name {
        "user_local_time" => {
            let line = render_user_local_time_line(runtime_projection.user_local_time.as_ref());
            if !line.is_empty()
                && runtime_projection
                    .rendered_block
                    .lines()
                    .any(|actual| actual == line)
            {
                line.chars().count()
            } else {
                0
            }
        }
        "expression_guidance" => {
            runtime_projection
                .expression_guidance
                .as_ref()
                .map_or(0, |expression| {
                    let block = render_subject_expression(expression);
                    if runtime_projection.rendered_block.contains(block.trim()) {
                        block.trim().chars().count()
                    } else {
                        0
                    }
                })
        }
        "subject_mount" => {
            runtime_projection
                .subject_mount
                .identity_mount
                .chars()
                .count()
                + runtime_projection
                    .subject_mount
                    .relationship_position
                    .chars()
                    .count()
                + runtime_projection
                    .subject_mount
                    .situated_now
                    .chars()
                    .count()
        }
        "governed_memory_evidence" => runtime_projection
            .governed_memory_evidence
            .iter()
            .map(|block| block.content.chars().count())
            .sum(),
        "boundary_and_disclosure_protocol" => runtime_projection
            .boundary_protocol
            .disclosure_rule
            .chars()
            .count(),
        "runtime_constraints" => {
            runtime_projection.runtime_awareness.chars().count()
                + runtime_projection
                    .runtime_constraints
                    .iter()
                    .map(|constraint| constraint.content.chars().count())
                    .sum::<usize>()
        }
        "work_integrity_covenant" => {
            runtime_projection.work_integrity.task_goal.chars().count()
                + runtime_projection
                    .work_integrity
                    .evidence_ceiling
                    .chars()
                    .count()
        }
        "procedural_evidence" => runtime_projection
            .procedural_evidence
            .iter()
            .map(|block| block.content.chars().count())
            .sum(),
        "protected_private_runtime_context" => runtime_projection
            .protected_private_runtime_context
            .iter()
            .filter(|block| {
                runtime_projection
                    .rendered_block
                    .contains(render_runtime_source_block(block).trim())
            })
            .map(|block| block.content.chars().count())
            .sum(),
        "agent_skill_hints" => runtime_projection
            .agent_skill_hints
            .iter()
            .map(|hint| hint.prompt_snippet.chars().count())
            .sum(),
        "external_knowledge_evidence" => runtime_projection
            .external_knowledge_evidence
            .iter()
            .map(|block| block.content.chars().count())
            .sum(),
        _ => 0,
    }
}

pub(super) fn render_user_local_time_line(
    local_time: Option<&crate::UserLocalTimeContext>,
) -> String {
    match local_time {
        Some(local) => format!(
            "The user's local time is {} ({}).",
            local.format_local_datetime(),
            local.local_weekday()
        ),
        None => String::new(),
    }
}

pub(super) fn render_runtime_awareness_block(
    _profile: ProfileId,
    request_pressure: PressureLevel,
    observed_pressure: PressureLevel,
) -> String {
    let pressure = max_pressure(request_pressure, observed_pressure);
    match pressure {
        PressureLevel::Normal => String::new(),
        PressureLevel::Cautious => {
            "I have limited resources right now and keep my reply focused".to_string()
        }
        PressureLevel::Critical => {
            "I have very limited resources right now and keep my reply brief".to_string()
        }
    }
}

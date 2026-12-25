#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    pub(super) fn build_recall_delivery_report(
        &self,
        context: RecallDeliveryBuildContext<'_>,
    ) -> MemoryRecallDeliveryReport {
        let RecallDeliveryBuildContext {
            runtime_budget,
            read_view,
            long_term_memory_store,
            long_term_owner_states,
            query,
            requested_limit,
            graph_rerank,
            candidate_owner_refs,
            temporal_operation,
            feature_flags,
        } = context;
        let budget = runtime_budget.recall_delivery_budget;
        let selected_limit = requested_limit
            .max(1)
            .min(budget.max_selected_candidates.max(1));
        let mut integrity_failures = Vec::new();
        let governed_candidate_ids = graph_rerank
            .reranked_candidate_ids
            .iter()
            .filter_map(
                |candidate_id| match candidate_owner_refs.get(candidate_id) {
                    Some(owner_ref)
                        if governed_memory_recall_candidate_id(owner_ref) == *candidate_id =>
                    {
                        Some(candidate_id.clone())
                    }
                    Some(_) => {
                        integrity_failures
                            .push("recall_delivery_candidate_owner_binding_mismatch".to_string());
                        None
                    }
                    None if candidate_id.starts_with("owner:") => {
                        integrity_failures
                            .push("recall_delivery_candidate_owner_binding_missing".to_string());
                        None
                    }
                    None => None,
                },
            )
            .collect::<Vec<_>>();
        let mut redacted_candidate_count = 0_usize;
        let mut records = BTreeMap::new();
        let mut owner_read_failed = BTreeSet::new();
        for candidate_id in &governed_candidate_ids {
            let owner_ref = candidate_owner_refs
                .get(candidate_id)
                .expect("governed candidates have exact typed owner bindings");
            let owner = match owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => long_term_owner_states
                    .get(owner_ref)
                    .map(|state| {
                        governed_indexes::project_long_term_evidence(
                            read_view,
                            &state.projection.material.to_current_projection()?,
                            &[],
                        )
                    })
                    .transpose()
                    .map(|owner| owner.map(GovernedRecallOwnerMaterial::LongTerm)),
                GovernedMemoryOwnerPlane::EvidenceDocument => self
                    .load_governed_recall_owner_material(
                        read_view,
                        long_term_memory_store,
                        owner_ref,
                    ),
                GovernedMemoryOwnerPlane::ConversationTranscript
                | GovernedMemoryOwnerPlane::MemoryGraph
                | GovernedMemoryOwnerPlane::RuntimeSkill
                | GovernedMemoryOwnerPlane::AgentToolExperience => Ok(None),
            };
            match owner {
                Ok(Some(material)) => {
                    records.insert(candidate_id.clone(), material);
                }
                Ok(None) => {}
                Err(error) => {
                    owner_read_failed.insert(candidate_id.clone());
                    integrity_failures.push(format!(
                        "recall_delivery_owner_read_failed:{}",
                        error.stage()
                    ));
                }
            }
        }
        let facet_keys = governed_candidate_ids
            .iter()
            .filter_map(|candidate_id| {
                let owner_ref = candidate_owner_refs.get(candidate_id)?;
                if owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm
                    && matches!(
                        temporal_operation,
                        crate::MemoryRecallTemporalOperation::HistoricalAsOf { .. }
                    )
                {
                    return None;
                }
                let scope_id = match owner_ref.owner_plane {
                    GovernedMemoryOwnerPlane::EvidenceDocument => match records.get(candidate_id) {
                        Some(GovernedRecallOwnerMaterial::EvidenceDocument(document)) => {
                            document.mounted_subject_id.as_str()
                        }
                        _ => self.governed_facet_owner_scope_id(owner_ref),
                    },
                    _ => self.governed_facet_owner_scope_id(owner_ref),
                };
                match scoped_memory_facet_owner_storage_key(
                    &self.config.memory_space_id,
                    scope_id,
                    owner_ref,
                ) {
                    Ok(key) => Some(key),
                    Err(error) => {
                        integrity_failures
                            .push(format!("recall_delivery_facet_scope_failed:{error}"));
                        None
                    }
                }
            })
            .collect::<Vec<_>>();
        let facet_docs = read_view
            .json_docs_by_keys(MEMORY_FACET_INDEX_NAMESPACE, &facet_keys)
            .unwrap_or_else(|error| {
                integrity_failures.push(format!(
                    "recall_delivery_facet_read_failed:{}",
                    error.stage()
                ));
                Vec::new()
            })
            .into_iter()
            .filter_map(
                |doc| match serde_json::from_value::<MemoryFacetIndexDoc>(doc.value) {
                    Ok(facet_doc) => Some((facet_doc.owner_ref.clone(), facet_doc)),
                    Err(_) => {
                        integrity_failures.push("recall_delivery_facet_decode_failed".to_string());
                        None
                    }
                },
            )
            .collect::<BTreeMap<_, _>>();
        struct GovernedDeliveryMaterial {
            owner_ref: Option<GovernedMemoryOwnerRef>,
            owner: Option<GovernedRecallOwnerMaterial>,
            evidence_bindings: Vec<GovernedEvidenceBinding>,
            owner_available: bool,
            citation_eligible: bool,
            privacy_eligible: bool,
            governed_binding_eligible: bool,
        }
        let mut governed_materials = BTreeMap::new();
        for candidate_id in &governed_candidate_ids {
            let owner_ref = candidate_owner_refs.get(candidate_id).cloned();
            let owner = records.get(candidate_id).cloned();
            let historical_long_term = owner_ref.as_ref().is_some_and(|owner_ref| {
                owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm
                    && matches!(
                        temporal_operation,
                        crate::MemoryRecallTemporalOperation::HistoricalAsOf { .. }
                    )
            });
            let owner_available = owner.is_some() && !owner_read_failed.contains(candidate_id);
            if owner_ref.is_none() {
                integrity_failures
                    .push("recall_delivery_candidate_owner_binding_missing".to_string());
            } else if !owner_available {
                integrity_failures.push("recall_delivery_owner_record_unavailable".to_string());
            }
            let privacy_eligible = owner
                .as_ref()
                .is_some_and(|owner| owner.privacy().projection_content_allowed());
            if owner_available && !privacy_eligible {
                redacted_candidate_count = redacted_candidate_count.saturating_add(1);
            }
            let facet_doc = owner_ref
                .as_ref()
                .and_then(|owner_ref| facet_docs.get(owner_ref));
            if owner_available && facet_doc.is_none() && !historical_long_term {
                integrity_failures.push("recall_delivery_facet_missing".to_string());
            };
            let facet_matches = if historical_long_term {
                owner_ref
                    .as_ref()
                    .zip(owner.as_ref())
                    .is_some_and(|(owner_ref, owner)| {
                        let GovernedRecallOwnerMaterial::LongTerm(entry) = owner else {
                            return false;
                        };
                        long_term_owner_states.get(owner_ref).is_some_and(|state| {
                            state.selected_decision.eligibility
                                == GovernedRecallEligibility::EligibleHistoricalAsOf
                                && state
                                    .projection
                                    .material
                                    .to_current_projection()
                                    .and_then(|raw| {
                                        governed_indexes::project_long_term_evidence(
                                            read_view,
                                            &raw,
                                            &[],
                                        )
                                    })
                                    .is_ok_and(|projection| projection == *entry)
                        })
                    })
            } else {
                owner
                    .as_ref()
                    .zip(facet_doc)
                    .is_some_and(|(owner, facet_doc)| match owner {
                        GovernedRecallOwnerMaterial::LongTerm(entry) => {
                            self.long_term_entry_matches_governed_facet(entry, facet_doc)
                        }
                        GovernedRecallOwnerMaterial::EvidenceDocument(document) => {
                            self.evidence_document_matches_governed_facet(document, facet_doc)
                        }
                    })
            };
            if owner_available && facet_doc.is_some() && !facet_matches && !historical_long_term {
                integrity_failures.push("recall_delivery_facet_contract_mismatch".to_string());
            }
            let evidence_bindings = owner
                .as_ref()
                .filter(|_| facet_matches)
                .map(GovernedRecallOwnerMaterial::evidence_bindings)
                .transpose();
            let evidence_bindings = match evidence_bindings {
                Ok(Some(bindings)) => bindings,
                Ok(None) => Vec::new(),
                Err(error) => {
                    integrity_failures.push(format!(
                        "recall_delivery_owner_evidence_binding_invalid:{}",
                        error.stage()
                    ));
                    Vec::new()
                }
            };
            let citation_eligible = !evidence_bindings.is_empty();
            let governed_binding_eligible = owner_ref
                .as_ref()
                .zip(owner.as_ref())
                .is_some_and(|(expected, owner)| expected == &owner.owner_ref())
                && facet_matches;
            governed_materials.insert(
                candidate_id.clone(),
                GovernedDeliveryMaterial {
                    owner_ref,
                    owner,
                    evidence_bindings,
                    owner_available,
                    citation_eligible,
                    privacy_eligible,
                    governed_binding_eligible,
                },
            );
        }
        let effective_time = match temporal_operation {
            crate::MemoryRecallTemporalOperation::Current => self.config.clock.now_secs(),
            crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time } => as_of_time,
        };
        let delivery_texts = governed_candidate_ids
            .iter()
            .filter_map(|candidate_id| {
                governed_materials.get(candidate_id).and_then(|material| {
                    let owner_ref = material.owner_ref.as_ref()?;
                    let lexical_eligible = material.owner_available
                        && material.governed_binding_eligible
                        && material.privacy_eligible
                        && match owner_ref.owner_plane {
                            GovernedMemoryOwnerPlane::LongTerm => {
                                long_term_owner_states.get(owner_ref).is_some_and(|state| {
                                    matches!(
                                        state.selected_decision.eligibility,
                                        GovernedRecallEligibility::EligibleCurrent
                                            | GovernedRecallEligibility::EligibleHistoricalAsOf
                                    )
                                })
                            }
                            GovernedMemoryOwnerPlane::EvidenceDocument => {
                                matches!(
                                    material.owner.as_ref(),
                                    Some(GovernedRecallOwnerMaterial::EvidenceDocument(document))
                                        if document.is_valid_at(effective_time)
                                )
                            }
                            GovernedMemoryOwnerPlane::ConversationTranscript
                            | GovernedMemoryOwnerPlane::MemoryGraph
                            | GovernedMemoryOwnerPlane::RuntimeSkill
                            | GovernedMemoryOwnerPlane::AgentToolExperience => false,
                        };
                    if !lexical_eligible {
                        return None;
                    }
                    let owner = material.owner.as_ref()?;
                    (
                        candidate_id.clone(),
                        owner.lexical_text(
                            query,
                            runtime_budget.recall_delivery_budget.max_capsule_chars,
                        ),
                    )
                        .into()
                })
            })
            .collect::<Vec<_>>();
        let lexical_scores = score_recall_delivery_texts(
            query,
            &delivery_texts
                .iter()
                .map(|(candidate_id, text)| RecallDeliveryText { candidate_id, text })
                .collect::<Vec<_>>(),
        )
        .into_iter()
        .map(|score| (score.candidate_id, score.score))
        .collect::<BTreeMap<_, _>>();
        let score_by_candidate = graph_rerank
            .score_breakdown
            .iter()
            .map(|score| (score.candidate_id.as_str(), score))
            .collect::<BTreeMap<_, _>>();
        let source_rank_by_candidate = graph_rerank
            .candidate_ids
            .iter()
            .enumerate()
            .map(|(index, candidate_id)| (candidate_id.as_str(), index + 1))
            .collect::<BTreeMap<_, _>>();
        let expanded_rank_by_candidate = graph_rerank
            .expanded_candidate_ids
            .iter()
            .enumerate()
            .map(|(index, candidate_id)| (candidate_id.as_str(), index + 1))
            .collect::<BTreeMap<_, _>>();
        let allocator_candidates = governed_candidate_ids
            .iter()
            .enumerate()
            .map(|(reranked_index, candidate_id)| {
                let material = governed_materials
                    .get(candidate_id)
                    .expect("every reranked candidate has delivery material");
                let score = score_by_candidate.get(candidate_id.as_str()).copied();
                let relevance_score = lexical_scores
                    .get(candidate_id)
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(
                        score
                            .map(|score| {
                                score
                                    .lexical_score
                                    .saturating_add(score.entity_alias_score)
                                    .saturating_add(score.temporal_anchor_score)
                                    .saturating_add(score.session_alias_score)
                                    .saturating_add(score.temporal_reasoning_score)
                                    .saturating_add(score.facet_exact_score)
                                    .saturating_add(score.facet_expanded_score)
                                    .saturating_add(score.facet_diversity_score)
                            })
                            .unwrap_or(0),
                    );
                let authority_score = score
                    .map(|score| {
                        score
                            .source_authority_score
                            .saturating_add(score.facet_authority_score)
                            .saturating_add(score.evidence_quality_score)
                    })
                    .unwrap_or(0);
                let temporal_eligible = match material.owner_ref.as_ref() {
                    Some(owner_ref)
                        if owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm =>
                    {
                        long_term_owner_states.get(owner_ref).is_some_and(|state| {
                            matches!(
                                state.selected_decision.eligibility,
                                GovernedRecallEligibility::EligibleCurrent
                                    | GovernedRecallEligibility::EligibleHistoricalAsOf
                            )
                        })
                    }
                    Some(owner_ref)
                        if owner_ref.owner_plane == GovernedMemoryOwnerPlane::EvidenceDocument =>
                    {
                        score.is_none_or(|score| score.stale_superseded_penalty == 0)
                            && matches!(
                                material.owner.as_ref(),
                                Some(GovernedRecallOwnerMaterial::EvidenceDocument(document))
                                    if document.is_valid_at(effective_time)
                            )
                    }
                    _ => false,
                };
                RecallDeliveryCandidate {
                    candidate_id: candidate_id.clone(),
                    evidence_bindings: material.evidence_bindings.clone(),
                    owner_available: material.owner_available,
                    citation_eligible: material.citation_eligible,
                    privacy_eligible: material.privacy_eligible,
                    governed_binding_eligible: material.governed_binding_eligible,
                    temporal_eligible,
                    source_rank: source_rank_by_candidate.get(candidate_id.as_str()).copied(),
                    expanded_rank: expanded_rank_by_candidate
                        .get(candidate_id.as_str())
                        .copied(),
                    reranked_rank: reranked_index + 1,
                    relevance_score: if feature_flags.delivery_relevance_fusion {
                        relevance_score
                    } else {
                        0
                    },
                    authority_score: if feature_flags.delivery_relevance_fusion {
                        authority_score
                    } else {
                        0
                    },
                }
            })
            .collect::<Vec<_>>();
        let ordering_policy = if feature_flags.evidence_family_rotation {
            RecallDeliveryOrderingPolicy::EvidenceFamilyRotationWithinEqualUtility
        } else {
            RecallDeliveryOrderingPolicy::RelevanceRank
        };
        let allocation = allocate_recall_delivery_candidates(
            &allocator_candidates,
            selected_limit,
            ordering_policy,
        );
        let selected_candidate_ids = allocation.selected_candidate_ids.clone();
        let selection_decisions = allocation
            .decisions
            .iter()
            .filter_map(|decision| {
                let owner_ref = governed_materials
                    .get(&decision.candidate_id)?
                    .owner_ref
                    .clone();
                Some(MemoryRecallSelectionDecision {
                    owner_ref,
                    candidate_id: decision.candidate_id.clone(),
                    canonical_evidence_groups: decision
                        .evidence_bindings
                        .iter()
                        .map(|binding| binding.canonical_evidence_group().to_string())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                    evidence_family_groups: decision
                        .evidence_bindings
                        .iter()
                        .map(|binding| binding.effective_evidence_family_group().to_string())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                    renderable_evidence_groups: decision
                        .renderable_evidence_bindings
                        .iter()
                        .map(|binding| binding.canonical_evidence_group().to_string())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                    selected: decision.selected,
                    drop_reason: decision.drop_reason,
                })
            })
            .collect::<Vec<_>>();
        if selection_decisions.len() != governed_candidate_ids.len() {
            integrity_failures.push("recall_delivery_selection_owner_binding_missing".to_string());
        }
        let render_budget_chars = budget
            .max_capsule_chars
            .min(
                runtime_budget
                    .projection_render_budget
                    .system_block_max_chars,
            )
            .max(1);
        let mut rendered_capsules = Vec::new();
        let mut render_decisions = Vec::new();
        let mut rendered_chars = 0_usize;
        let mut covered_groups = BTreeSet::new();
        let mut rendered_family_groups = BTreeSet::new();

        for candidate_id in &selected_candidate_ids {
            if !feature_flags.render_capsule {
                render_decisions.push(MemoryRecallRenderDecision {
                    candidate_id: candidate_id.clone(),
                    rendered: false,
                    drop_reason: Some(MemoryRecallRenderDropReason::OwnerRecordUnavailable),
                });
                continue;
            }
            let Some(material) = governed_materials.get(candidate_id) else {
                render_decisions.push(MemoryRecallRenderDecision {
                    candidate_id: candidate_id.clone(),
                    rendered: false,
                    drop_reason: Some(MemoryRecallRenderDropReason::OwnerRecordUnavailable),
                });
                continue;
            };
            let Some(owner) = material.owner.as_ref() else {
                integrity_failures
                    .push("recall_delivery_selected_owner_record_unavailable".to_string());
                render_decisions.push(MemoryRecallRenderDecision {
                    candidate_id: candidate_id.clone(),
                    rendered: false,
                    drop_reason: Some(MemoryRecallRenderDropReason::OwnerRecordUnavailable),
                });
                continue;
            };
            let renderable_bindings = allocation
                .decisions
                .iter()
                .find(|decision| decision.candidate_id == *candidate_id)
                .map(|decision| decision.renderable_evidence_bindings.as_slice())
                .unwrap_or_default();
            let renderable_groups = renderable_bindings
                .iter()
                .map(GovernedEvidenceBinding::canonical_evidence_group)
                .collect::<BTreeSet<_>>();
            let mut evidence_bindings = material
                .evidence_bindings
                .iter()
                .filter(|binding| renderable_groups.contains(binding.canonical_evidence_group()))
                .cloned()
                .collect::<Vec<_>>();
            if feature_flags.capsule_dedupe {
                evidence_bindings
                    .retain(|binding| !covered_groups.contains(binding.canonical_evidence_group()));
            } else {
                evidence_bindings = material.evidence_bindings.clone();
            }
            let groups = evidence_bindings
                .iter()
                .map(|binding| binding.canonical_evidence_group().to_string())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            if evidence_bindings.is_empty() {
                render_decisions.push(MemoryRecallRenderDecision {
                    candidate_id: candidate_id.clone(),
                    rendered: false,
                    drop_reason: Some(MemoryRecallRenderDropReason::DuplicateCapsuleGroup),
                });
                continue;
            }
            if rendered_capsules.len() >= budget.max_rendered_capsules.max(1) {
                render_decisions.push(MemoryRecallRenderDecision {
                    candidate_id: candidate_id.clone(),
                    rendered: false,
                    drop_reason: Some(MemoryRecallRenderDropReason::CapsuleBudgetExhausted),
                });
                continue;
            }
            let remaining_chars = render_budget_chars.saturating_sub(rendered_chars);
            if remaining_chars == 0 {
                render_decisions.push(MemoryRecallRenderDecision {
                    candidate_id: candidate_id.clone(),
                    rendered: false,
                    drop_reason: Some(MemoryRecallRenderDropReason::RenderBudgetExhausted),
                });
                continue;
            }
            let content = owner.capsule_content(query).trim().to_string();
            if content.is_empty() {
                render_decisions.push(MemoryRecallRenderDecision {
                    candidate_id: candidate_id.clone(),
                    rendered: false,
                    drop_reason: Some(MemoryRecallRenderDropReason::OwnerRecordUnavailable),
                });
                continue;
            }
            if content.chars().count() > remaining_chars {
                render_decisions.push(MemoryRecallRenderDecision {
                    candidate_id: candidate_id.clone(),
                    rendered: false,
                    drop_reason: Some(MemoryRecallRenderDropReason::RenderBudgetExhausted),
                });
                continue;
            }
            let evidence_ref_views = evidence_bindings
                .iter()
                .map(|binding| evidence_ref_view(binding.safe_evidence_ref(), owner.privacy()))
                .collect::<Vec<_>>();
            let visible_evidence_refs = evidence_ref_views
                .iter()
                .filter_map(|view| view.reference.clone())
                .collect::<Vec<_>>();
            let source_locator_view = owner.source_locator_view(&self.config.memory_space_id);
            let score = score_by_candidate.get(candidate_id.as_str()).copied();
            let facet_summary = score
                .map(|score| {
                    if score.facet_exact_score > 0 {
                        "exact".to_string()
                    } else if score.facet_expanded_score > 0 {
                        "expanded".to_string()
                    } else {
                        "none".to_string()
                    }
                })
                .unwrap_or_else(|| "none".to_string());
            let capsule_chars = content.chars().count();
            let owner_ref = owner.owner_ref();
            let owner_validity = long_term_owner_states
                .get(&owner_ref)
                .map(|state| &state.projection.validity);
            rendered_chars = rendered_chars.saturating_add(capsule_chars);
            for group in &groups {
                covered_groups.insert(group.clone());
            }
            rendered_family_groups.extend(
                evidence_bindings
                    .iter()
                    .map(|binding| binding.effective_evidence_family_group().to_string()),
            );
            rendered_capsules.push(MemoryRenderedEvidenceCapsule {
                owner_ref,
                candidate_id: candidate_id.clone(),
                content,
                evidence_ref_views,
                visible_evidence_refs,
                canonical_evidence_groups: groups,
                source_locator_view,
                observed_at: owner.observed_at(),
                valid_from: owner_validity.map(|validity| validity.valid_from),
                valid_until: owner_validity.and_then(|validity| validity.valid_until),
                facet_summary,
                redaction_state: owner.privacy().label().to_string(),
                shared_fact_surface_allowed: owner.shared_fact_surface_allowed(),
                rendered_chars: capsule_chars,
            });
            render_decisions.push(MemoryRecallRenderDecision {
                candidate_id: candidate_id.clone(),
                rendered: true,
                drop_reason: None,
            });
        }

        integrity_failures.sort();
        integrity_failures.dedup();
        let mut delivery_drop_reasons = render_decisions
            .iter()
            .filter_map(|decision| decision.drop_reason)
            .map(recall_render_drop_reason_label)
            .map(str::to_string)
            .collect::<Vec<_>>();
        delivery_drop_reasons.extend(
            selection_decisions
                .iter()
                .filter_map(|decision| decision.drop_reason)
                .map(MemoryRecallSelectionDropReason::label)
                .map(str::to_string),
        );
        delivery_drop_reasons.sort();
        delivery_drop_reasons.dedup();
        MemoryRecallDeliveryReport {
            schema_version: crate::MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
            owner: "bm-sdk::MemoryRuntime".to_string(),
            selection_strategy: "profile_bounded_exact_evidence_coverage_with_relevance_fusion_v2"
                .to_string(),
            render_strategy: "governed_evidence_capsule_v1".to_string(),
            requested_limit: requested_limit.max(1),
            profile_selected_ceiling: budget.max_selected_candidates,
            loss_ledger_entry_ceiling: budget.max_loss_ledger_entries,
            governed_candidate_count: governed_materials.len(),
            redacted_candidate_count,
            selected_candidate_ids,
            selection_decisions,
            covered_evidence_family_groups: rendered_family_groups.into_iter().collect(),
            rendered_capsules,
            render_decisions,
            render_budget_chars,
            rendered_chars,
            render_growth: 0,
            integrity_failures,
            delivery_drop_reasons,
        }
    }

    pub(super) fn build_recall_privacy_report(
        &self,
        context: RecallPrivacyBuildContext<'_>,
    ) -> MemoryEvalRecallPrivacyReport {
        let RecallPrivacyBuildContext {
            read_view,
            long_term_memory_store,
            long_term_owner_states,
            candidate_owner_refs,
            source_candidate_ids,
            graph_anchor_candidate_ids,
            graph_rerank,
            graph_gate,
            delivery_report,
        } = context;
        let mut failures = graph_gate
            .failures
            .iter()
            .filter(|failure| failure.contains("raw_soul_private"))
            .cloned()
            .collect::<Vec<_>>();
        let mut candidate_ids = source_candidate_ids
            .iter()
            .chain(graph_anchor_candidate_ids)
            .chain(&graph_rerank.expanded_candidate_ids)
            .chain(&graph_rerank.reranked_candidate_ids)
            .chain(&delivery_report.selected_candidate_ids)
            .cloned()
            .collect::<BTreeSet<_>>();
        candidate_ids.extend(
            delivery_report
                .rendered_capsules
                .iter()
                .map(|capsule| capsule.candidate_id.clone()),
        );
        let mut checked_long_term_owner_count = 0_u32;
        let mut checked_evidence_document_owner_count = 0_u32;
        let mut redacted_candidate_ids = Vec::new();
        for candidate_id in candidate_ids {
            let Some(owner_ref) = candidate_owner_refs.get(&candidate_id) else {
                continue;
            };
            if governed_memory_recall_candidate_id(owner_ref) != candidate_id {
                failures.push("recall_privacy_candidate_owner_binding_mismatch".to_string());
                continue;
            }
            let owner = match owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => long_term_owner_states
                    .get(owner_ref)
                    .map(|state| {
                        governed_indexes::project_long_term_evidence(
                            read_view,
                            &state.projection.material.to_current_projection()?,
                            &[],
                        )
                    })
                    .transpose()
                    .map(|owner| owner.map(GovernedRecallOwnerMaterial::LongTerm)),
                GovernedMemoryOwnerPlane::EvidenceDocument => self
                    .load_governed_recall_owner_material(
                        read_view,
                        long_term_memory_store,
                        owner_ref,
                    ),
                GovernedMemoryOwnerPlane::ConversationTranscript
                | GovernedMemoryOwnerPlane::MemoryGraph
                | GovernedMemoryOwnerPlane::RuntimeSkill
                | GovernedMemoryOwnerPlane::AgentToolExperience => Ok(None),
            };
            match owner {
                Ok(Some(owner)) => {
                    match owner_ref.owner_plane {
                        GovernedMemoryOwnerPlane::LongTerm => {
                            checked_long_term_owner_count =
                                checked_long_term_owner_count.saturating_add(1);
                        }
                        GovernedMemoryOwnerPlane::EvidenceDocument => {
                            checked_evidence_document_owner_count =
                                checked_evidence_document_owner_count.saturating_add(1);
                        }
                        GovernedMemoryOwnerPlane::ConversationTranscript
                        | GovernedMemoryOwnerPlane::MemoryGraph
                        | GovernedMemoryOwnerPlane::RuntimeSkill
                        | GovernedMemoryOwnerPlane::AgentToolExperience => {
                            failures.push(
                                "recall_privacy_unsupported_governed_owner_plane".to_string(),
                            );
                        }
                    }
                    if !owner.privacy().projection_content_allowed() {
                        redacted_candidate_ids.push(format!(
                            "redacted:{:016x}",
                            fnv1a64(candidate_id.as_bytes())
                        ));
                    }
                }
                Ok(None) => failures.push("recall_privacy_owner_missing".to_string()),
                Err(error) => failures.push(format!(
                    "recall_privacy_owner_read_failed:{}",
                    error.stage()
                )),
            }
        }
        if !redacted_candidate_ids.is_empty() {
            failures.push("private_owner_reached_recall_surface".to_string());
        }
        redacted_candidate_ids.sort();
        redacted_candidate_ids.dedup();
        failures.sort();
        failures.dedup();
        MemoryEvalRecallPrivacyReport {
            passed: failures.is_empty(),
            checked_long_term_owner_count,
            checked_evidence_document_owner_count,
            private_raw_candidate_count: redacted_candidate_ids.len() as u32,
            redacted_candidate_ids,
            failures,
        }
    }

    pub(super) fn commit_memory_write_transaction(
        &self,
        commit: MemoryWriteTransactionCommit<'_>,
    ) -> Result<(RuntimeLifecycleReport, MemoryWriteTransactionReport)> {
        self.commit_memory_write_transaction_with_graph_repair_authority_and_scope(
            commit, None, None, None, None,
        )
    }

    pub(super) fn commit_memory_write_transaction_with_operation(
        &self,
        commit: MemoryWriteTransactionCommit<'_>,
        mutation_operation: Option<MemoryMutationExecutionContext>,
    ) -> Result<(RuntimeLifecycleReport, MemoryWriteTransactionReport)> {
        self.commit_memory_write_transaction_with_graph_repair_authority_and_scope(
            commit,
            None,
            None,
            mutation_operation,
            None,
        )
    }
}

impl MemoryRuntime {
    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn commit_memory_write_transaction_in_runtime_skill_scope_with_operation(
        &self,
        commit: MemoryWriteTransactionCommit<'_>,
        owning_scope: &RuntimeSkillOwningScope,
        mutation_operation: Option<MemoryMutationExecutionContext>,
    ) -> Result<(RuntimeLifecycleReport, MemoryWriteTransactionReport)> {
        let scope = self.runtime_skill_transaction_scope(owning_scope)?;
        self.commit_memory_write_transaction_with_graph_repair_authority_and_scope(
            commit,
            None,
            Some(scope),
            mutation_operation,
            None,
        )
    }

    pub(super) fn commit_graph_integrity_repair_transaction(
        &self,
        commit: MemoryWriteTransactionCommit<'_>,
    ) -> Result<(RuntimeLifecycleReport, MemoryWriteTransactionReport)> {
        self.commit_memory_write_transaction_with_graph_repair_authority_and_scope(
            commit,
            Some(GraphRepairAuthority::issue_for_integrity_maintenance()),
            None,
            None,
            None,
        )
    }

    pub(super) fn commit_memory_write_transaction_with_graph_repair_authority_and_scope(
        &self,
        commit: MemoryWriteTransactionCommit<'_>,
        graph_repair_authority: Option<GraphRepairAuthority>,
        transaction_scope: Option<StoreEventScope>,
        mutation_operation: Option<MemoryMutationExecutionContext>,
        long_term_control_authority: Option<LongTermControlAuthorization>,
    ) -> Result<(RuntimeLifecycleReport, MemoryWriteTransactionReport)> {
        let MemoryWriteTransactionCommit {
            lifecycle,
            operation,
            lifecycle_kind,
            lifecycle_effect,
            changed,
            summary,
            extra_payload,
            mut plan,
            changed_count,
        } = commit;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "memory_write_transaction_unavailable",
                "transactional memory writes require StorePlatform-backed runtime",
            )
        })?;
        let transaction_timestamp = self.config.clock.now_secs();
        let mutation_operation_plan = mutation_operation
            .map(|context| {
                StoreMutationOperationPlan::new(
                    context.identity,
                    context.intent_digest,
                    if changed_count > 0 {
                        MemoryMutationEffect::Changed
                    } else {
                        MemoryMutationEffect::Noop
                    },
                    changed_count,
                    self.config.scoped_runtime.actor_subject_id.clone(),
                    transaction_timestamp,
                )
                .map(|plan| {
                    plan.with_long_term_control_authority(long_term_control_authority.clone())
                })
            })
            .transpose()?;
        let transaction_id = mutation_operation_plan
            .as_ref()
            .map(|operation| operation.transaction_id().to_string())
            .unwrap_or_else(|| format!("memory_write_txn_{}", lifecycle.event_id));
        bind_control_audit_transaction_id(&mut plan.mutations, &transaction_id)?;
        let mut lifecycle_report =
            lifecycle.finish_success(transaction_timestamp, changed, summary);
        self.append_graph_owner_cascade_mutations(&mut plan.mutations, &mut plan.preconditions)?;
        self.append_graph_owner_closure_preconditions(&plan.mutations, &mut plan.preconditions)?;
        plan.mutations.push(StoreMutation::AppendEvent {
            event: Box::new(self.planned_lifecycle_store_event(
                &transaction_id,
                operation,
                lifecycle_kind,
                lifecycle_effect,
                &lifecycle_report,
                extra_payload,
            )?),
        });
        let batch = StoreMutationBatch {
            transaction_id,
            operation: operation.to_string(),
            scope: transaction_scope.unwrap_or_else(|| self.memory_write_transaction_scope()),
            mutations: plan.mutations,
        };
        let runtime_budget = self.runtime_budget();
        if graph_repair_authority.is_some() && !plan.blob_preconditions.is_empty() {
            return Err(Error::config(
                "memory_graph_repair_blob_precondition",
                "graph repair plans cannot carry unrelated blob owner mutations",
            ));
        }
        let (store_report, mutation_receipt, mutation_replayed) = match (
            graph_repair_authority,
            mutation_operation_plan,
        ) {
            (Some(_), Some(_)) => {
                return Err(Error::config(
                    "memory_mutation_operation_commit",
                    "operation receipts are not valid for graph repair authority",
                ));
            }
            (Some(authority), None) => (
                store_platform.commit_governed_graph_repair_transaction_with_runtime_budget(
                    batch,
                    &plan.preconditions,
                    authority,
                    &runtime_budget,
                )?,
                None,
                false,
            ),
            (None, Some(operation)) => match store_platform
                .commit_memory_mutation_operation_with_blob_preconditions_and_runtime_budget(
                    batch,
                    &plan.preconditions,
                    &plan.blob_preconditions,
                    operation,
                    &runtime_budget,
                )? {
                StoreMutationOperationOutcome::Committed { receipt, report } => {
                    (report, Some(receipt), false)
                }
                StoreMutationOperationOutcome::Replayed { receipt } => {
                    let report = StoreMutationBatchReport {
                        transaction_id: receipt.transaction_id.clone(),
                        admitted: true,
                        committed: true,
                        mutations: 0,
                        events: 0,
                        changed_json: 0,
                        changed_blobs: 0,
                        learning_work_enqueued: false,
                        event_ids: Vec::new(),
                        budget_report: StoreMutationBudgetReport::default(),
                    };
                    (report, Some(receipt), true)
                }
            },
            (None, None) if long_term_control_authority.is_some() => (
                store_platform.commit_authorized_long_term_control_transaction(
                    batch,
                    &plan.preconditions,
                    &plan.blob_preconditions,
                    long_term_control_authority
                        .as_ref()
                        .expect("matched control authority"),
                    &runtime_budget,
                )?,
                None,
                false,
            ),
            (None, None) => (
                store_platform
                    .commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget(
                        batch,
                        &plan.preconditions,
                        &plan.blob_preconditions,
                        &runtime_budget,
                    )?,
                None,
                false,
            ),
        };
        if store_report.learning_work_enqueued {
            self.notify_learning_wake_sinks();
        }
        lifecycle_report.audit_event_id = store_report
            .event_ids
            .iter()
            .find(|id| **id == lifecycle_report.event_id)
            .cloned();
        Ok((
            lifecycle_report,
            memory_write_transaction_report(
                operation,
                changed_count,
                store_report,
                mutation_receipt,
                mutation_replayed,
            ),
        ))
    }

    pub(super) fn commit_memory_mutation_batch(
        &self,
        operation: &str,
        plan: MemoryStoreMutationPlan,
    ) -> Result<StoreMutationBatchReport> {
        self.commit_memory_mutation_batch_in_scope(
            operation,
            plan,
            self.memory_write_transaction_scope(),
            StorePlatform::commit_governed_memory_transaction_with_runtime_budget_at,
        )
    }

    pub(super) fn commit_memory_mutation_batch_in_scope(
        &self,
        operation: &str,
        mut plan: MemoryStoreMutationPlan,
        scope: StoreEventScope,
        commit: impl FnOnce(
            &StorePlatform,
            StoreMutationBatch,
            &[StoreJsonPrecondition],
            &RuntimeBudgetReport,
            u64,
        ) -> Result<StoreMutationBatchReport>,
    ) -> Result<StoreMutationBatchReport> {
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "memory_write_transaction_unavailable",
                "transactional memory writes require StorePlatform-backed runtime",
            )
        })?;
        let transaction_timestamp = self.config.clock.now_secs();
        let transaction_id = format!(
            "memory_write_txn_{}",
            deterministic_transaction_suffix(
                operation,
                transaction_timestamp,
                plan.mutations.len()
            )
        );
        bind_control_audit_transaction_id(&mut plan.mutations, &transaction_id)?;
        self.append_graph_owner_cascade_mutations(&mut plan.mutations, &mut plan.preconditions)?;
        self.append_graph_owner_closure_preconditions(&plan.mutations, &mut plan.preconditions)?;
        let runtime_budget = self.runtime_budget();
        let report = commit(
            store_platform,
            StoreMutationBatch {
                transaction_id,
                operation: operation.to_string(),
                scope,
                mutations: plan.mutations,
            },
            &plan.preconditions,
            &runtime_budget,
            transaction_timestamp,
        )?;
        if report.learning_work_enqueued {
            self.notify_learning_wake_sinks();
        }
        Ok(report)
    }

    pub(super) fn append_graph_owner_cascade_mutations(
        &self,
        mutations: &mut Vec<StoreMutation>,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        if mutations.iter().any(|mutation| {
            matches!(
                mutation,
                StoreMutation::PutJson { namespace, .. }
                    | StoreMutation::DeleteJson { namespace, .. }
                    if namespace == MEMORY_GRAPH_MANIFEST_NAMESPACE
            )
        }) {
            return Ok(());
        }

        let mut affected_owner_refs = BTreeSet::new();
        for mutation in mutations.iter() {
            match mutation {
                StoreMutation::PutJson {
                    namespace, value, ..
                } if namespace == "long_term" => {
                    let entry = serde_json::from_value::<LongTermMemoryEntry>(value.clone())
                        .map_err(|error| {
                            Error::config(
                                "memory_graph_owner_cascade_integrity_failed",
                                error.to_string(),
                            )
                        })?;
                    affected_owner_refs.insert(GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::LongTerm,
                        entry.id,
                    ));
                }
                StoreMutation::DeleteJson {
                    namespace,
                    record_key,
                    ..
                } if namespace == "long_term" => {
                    if record_key.trim().is_empty() {
                        return Err(Error::config(
                            "memory_graph_owner_cascade_integrity_failed",
                            "long-term delete is missing its logical owner id",
                        ));
                    }
                    affected_owner_refs.insert(GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::LongTerm,
                        record_key.clone(),
                    ));
                }
                StoreMutation::PutJson {
                    namespace, value, ..
                } if namespace == crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE => {
                    let material =
                        serde_json::from_value::<LongTermMemoryVersionMaterial>(value.clone())
                            .map_err(|error| {
                                Error::config(
                                    "memory_graph_owner_cascade_integrity_failed",
                                    error.to_string(),
                                )
                            })?;
                    affected_owner_refs.insert(material.owner_ref);
                }
                StoreMutation::PutJson {
                    namespace, value, ..
                } if namespace == crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
                    let head = serde_json::from_value::<LongTermMemoryHeadManifest>(value.clone())
                        .map_err(|error| {
                            Error::config(
                                "memory_graph_owner_cascade_integrity_failed",
                                error.to_string(),
                            )
                        })?;
                    affected_owner_refs.insert(head.owner_ref);
                }
                StoreMutation::DeleteJson { namespace, key, .. }
                    if namespace == crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE =>
                {
                    let value = preconditions
                        .iter()
                        .find_map(|precondition| match precondition {
                            StoreJsonPrecondition::Exact {
                                namespace: expected_ns,
                                key: expected_key,
                                value,
                            } if expected_ns == namespace && expected_key == key => Some(value),
                            _ => None,
                        })
                        .ok_or_else(|| {
                            Error::config(
                                "memory_graph_owner_cascade_integrity_failed",
                                "long-term head delete requires an exact typed precondition",
                            )
                        })?;
                    let head = serde_json::from_value::<LongTermMemoryHeadManifest>(value.clone())
                        .map_err(|error| {
                            Error::config(
                                "memory_graph_owner_cascade_integrity_failed",
                                error.to_string(),
                            )
                        })?;
                    affected_owner_refs.insert(head.owner_ref);
                }
                StoreMutation::PutJson {
                    namespace, value, ..
                } if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
                    let document = serde_json::from_value::<GovernedEvidenceDocument>(
                        value.clone(),
                    )
                    .map_err(|error| {
                        Error::config(
                            "memory_graph_owner_cascade_integrity_failed",
                            error.to_string(),
                        )
                    })?;
                    affected_owner_refs.insert(GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::EvidenceDocument,
                        document.document_id,
                    ));
                }
                StoreMutation::DeleteJson { namespace, key, .. }
                    if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE =>
                {
                    let value = preconditions
                        .iter()
                        .find_map(|precondition| match precondition {
                            StoreJsonPrecondition::Exact {
                                namespace: expected_ns,
                                key: expected_key,
                                value,
                            } if expected_ns == namespace && expected_key == key => Some(value),
                            _ => None,
                        })
                        .ok_or_else(|| {
                            Error::config(
                                "memory_graph_owner_cascade_integrity_failed",
                                "evidence document delete requires an exact typed precondition",
                            )
                        })?;
                    let document = serde_json::from_value::<GovernedEvidenceDocument>(
                        value.clone(),
                    )
                    .map_err(|error| {
                        Error::config(
                            "memory_graph_owner_cascade_integrity_failed",
                            error.to_string(),
                        )
                    })?;
                    affected_owner_refs.insert(GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::EvidenceDocument,
                        document.document_id,
                    ));
                }
                _ => {}
            }
        }
        if affected_owner_refs.is_empty() {
            return Ok(());
        }
        let graph_subject_ids = self
            .config
            .subject_registry
            .registered_subject_ids()
            .map_err(|reason| Error::config("subject_registry_contract_invalid", reason))?;
        for graph_subject_id in graph_subject_ids {
            let closure = self
                .load_graph_closure_for_mutation(&graph_subject_id)
                .map_err(|failures| {
                    Error::config(
                        "memory_graph_owner_cascade_integrity_failed",
                        failures.join(","),
                    )
                })?;
            merge_json_preconditions(
                preconditions,
                vec![memory_graph_manifest_precondition(
                    closure.as_ref().map(|closure| &closure.manifest),
                    &self.config.memory_space_id,
                    &graph_subject_id,
                )?],
            )?;
            let Some(closure) = closure else {
                continue;
            };
            let affected_node_ids = closure
                .node_memberships
                .iter()
                .filter(|membership| affected_owner_refs.contains(&membership.owner_ref))
                .map(|membership| membership.node_id.clone())
                .collect::<BTreeSet<_>>();
            let mut removed_node_ids =
                self.invalid_graph_owner_ids_for_subject(&closure, &graph_subject_id)?;
            removed_node_ids.extend(affected_node_ids);
            if removed_node_ids.is_empty() {
                continue;
            }
            let rewrite = self.plan_graph_closure_removal_for_subject(
                &closure,
                &removed_node_ids,
                &graph_subject_id,
            )?;
            merge_json_preconditions(
                preconditions,
                memory_graph_closure_preconditions(
                    Some(&closure),
                    &self.config.memory_space_id,
                    &graph_subject_id,
                )?,
            )?;
            mutations.extend(rewrite.mutations);
        }
        Ok(())
    }

    pub(super) fn append_graph_owner_closure_preconditions(
        &self,
        mutations: &[StoreMutation],
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        let mut owner_refs = BTreeSet::new();
        let mut evidence_owner_subjects = BTreeMap::new();
        let mut mutated_or_preconditioned_evidence_keys = BTreeSet::new();
        for mutation in mutations {
            match mutation {
                StoreMutation::PutJson {
                    namespace,
                    key,
                    value,
                    ..
                } if namespace == MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE => {
                    let membership =
                        serde_json::from_value::<MemoryGraphNodeMembership>(value.clone())
                            .map_err(|error| {
                                Error::config("memory_graph_owner_precondition", error.to_string())
                            })?;
                    if membership.owner_ref.owner_plane
                        == GovernedMemoryOwnerPlane::EvidenceDocument
                    {
                        evidence_owner_subjects
                            .insert(membership.owner_ref.clone(), membership.mounted_subject_id);
                    }
                    owner_refs.insert(membership.owner_ref);
                    let _ = key;
                }
                StoreMutation::PutJson { namespace, key, .. }
                | StoreMutation::DeleteJson { namespace, key, .. }
                    if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE =>
                {
                    mutated_or_preconditioned_evidence_keys.insert(key.clone());
                }
                _ => {}
            }
        }
        for precondition in preconditions.iter() {
            match precondition {
                StoreJsonPrecondition::Exact {
                    namespace, value, ..
                } if namespace == MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE => {
                    let membership =
                        serde_json::from_value::<MemoryGraphNodeMembership>(value.clone())
                            .map_err(|error| {
                                Error::config("memory_graph_owner_precondition", error.to_string())
                            })?;
                    if membership.owner_ref.owner_plane
                        == GovernedMemoryOwnerPlane::EvidenceDocument
                    {
                        evidence_owner_subjects
                            .insert(membership.owner_ref.clone(), membership.mounted_subject_id);
                    }
                    owner_refs.insert(membership.owner_ref);
                }
                StoreJsonPrecondition::Exact { namespace, key, .. }
                | StoreJsonPrecondition::Absent { namespace, key }
                    if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE =>
                {
                    mutated_or_preconditioned_evidence_keys.insert(key.clone());
                }
                _ => {}
            }
        }
        if owner_refs.is_empty() {
            return Ok(());
        }
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "memory_graph_owner_precondition",
                "graph owner closure requires StorePlatform-backed runtime",
            )
        })?;
        let mut owner_preconditions = Vec::new();
        let mut manifest_cache: BTreeMap<String, Option<GovernedEvidenceSourceClaimManifest>> =
            BTreeMap::new();
        for owner_ref in owner_refs {
            match owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => {
                    let head_key = long_term_version_head_key(
                        &self.config.memory_space_id,
                        &self.config.memory_space_id,
                        &owner_ref,
                    )?;
                    let head_value = store
                        .read_json_docs_by_keys(
                            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                            std::slice::from_ref(&head_key),
                        )?
                        .into_iter()
                        .next()
                        .map(|doc| doc.value);
                    owner_preconditions.push(json_precondition(
                        crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                        &head_key,
                        head_value.clone(),
                    ));
                    let Some(head_value) = head_value else {
                        continue;
                    };
                    let head = serde_json::from_value::<LongTermMemoryHeadManifest>(head_value)
                        .map_err(|error| {
                            Error::config("memory_graph_owner_precondition", error.to_string())
                        })?;
                    let material_key = long_term_version_material_key(
                        &self.config.memory_space_id,
                        &self.config.memory_space_id,
                        &owner_ref,
                        head.current_revision,
                    )?;
                    let material_value = store
                        .read_json_docs_by_keys(
                            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                            std::slice::from_ref(&material_key),
                        )?
                        .into_iter()
                        .next()
                        .map(|doc| doc.value);
                    owner_preconditions.push(json_precondition(
                        crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                        &material_key,
                        material_value,
                    ));
                }
                GovernedMemoryOwnerPlane::EvidenceDocument => {
                    let key = scoped_governed_evidence_document_key(
                        &self.config.memory_space_id,
                        &owner_ref.owner_id,
                    )?;
                    if mutated_or_preconditioned_evidence_keys.contains(&key) {
                        continue;
                    }
                    let subject_id = evidence_owner_subjects
                        .get(&owner_ref)
                        .map(String::as_str)
                        .unwrap_or_else(|| self.config.scoped_runtime.mounted_subject_id.trim());
                    if !manifest_cache.contains_key(subject_id) {
                        let manifest_key = governed_evidence_source_claim_manifest_key(
                            &self.config.memory_space_id,
                            subject_id,
                        )?;
                        let preconditioned_value = preconditions.iter().find_map(|p| match p {
                            StoreJsonPrecondition::Exact {
                                namespace,
                                key,
                                value,
                            } if namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
                                && key == &manifest_key =>
                            {
                                Some(Some(value.clone()))
                            }
                            StoreJsonPrecondition::Absent { namespace, key }
                                if namespace
                                    == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
                                    && key == &manifest_key =>
                            {
                                Some(None)
                            }
                            _ => None,
                        });
                        let manifest_value = match preconditioned_value {
                            Some(existing) => existing,
                            None => {
                                let loaded = store
                                    .read_json_docs_by_keys(
                                        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
                                        std::slice::from_ref(&manifest_key),
                                    )?
                                    .into_iter()
                                    .next()
                                    .map(|doc| doc.value);
                                owner_preconditions.push(json_precondition(
                                    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
                                    &manifest_key,
                                    loaded.clone(),
                                ));
                                loaded
                            }
                        };
                        let decoded = manifest_value
                            .map(serde_json::from_value::<GovernedEvidenceSourceClaimManifest>)
                            .transpose()
                            .map_err(|error| {
                                Error::config("memory_graph_owner_precondition", error.to_string())
                            })?;
                        manifest_cache.insert(subject_id.to_string(), decoded);
                    }
                    if manifest_cache
                        .get(subject_id)
                        .and_then(Option::as_ref)
                        .is_some_and(|manifest| manifest.binding_for_owner(&key).is_some())
                    {
                        continue;
                    }
                    let value = store
                        .read_json_docs_by_keys(
                            GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                            std::slice::from_ref(&key),
                        )?
                        .into_iter()
                        .next()
                        .map(|doc| doc.value);
                    owner_preconditions.push(json_precondition(
                        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                        &key,
                        value,
                    ));
                }
                _ => {
                    return Err(Error::config(
                        "memory_graph_owner_precondition",
                        format!(
                            "unsupported governed graph owner plane {}",
                            owner_ref.owner_plane.as_str()
                        ),
                    ));
                }
            }
        }
        merge_json_preconditions(preconditions, owner_preconditions)
    }

    pub(super) fn plan_long_term_memory_refresh_transactional(
        &self,
        http: &mut (dyn LlmHttpClient + '_),
        llm: &(dyn CoreLlmClient + Send + Sync + '_),
        ctx: LongTermMemoryRefreshTransactionContext<'_>,
    ) -> Result<(LongTermMemoryRefreshOutcome, MemoryStoreMutationPlan)> {
        let source_scope = bm_core::memory::PrivateFactScope::resolve(
            &self.config.subject_registry,
            &self.config.scoped_runtime,
        )?;
        if ctx.admitted_turn.require_source_scope()? != &source_scope {
            return Err(Error::config_code(
                "long_term_source_authority",
                "private_partition_mismatch",
            ));
        }
        let governed = GovernedLongTermMemoryReadView {
            runtime: self,
            inner: ctx.long_term_memory_store,
            facet_store: self.config.store_platform.as_ref(),
        };
        let planning_long_term = PlanningLongTermMemoryStore::new(
            &governed,
            &self.config.scoped_runtime.actor_subject_id,
            self.long_term_sources(Some(ctx.admitted_turn)),
        )?;
        let refresh_context = LongTermMemoryRefreshContext {
            memory_store: ctx.memory_store,
            session_store: ctx.session_store,
            session_summary_store: ctx.session_summary_store,
            long_term_memory_store: &planning_long_term,
            extraction_state_store: ctx.extraction_state_store,
            turn_ledger_store: ctx.turn_ledger_store,
            skill_storage: ctx.skill_storage,
            draft_admission_policy: ctx.draft_admission_policy,
            canonical_turn_only: true,
            source_scope,
        };
        let outcome = if ctx.strict_model_contract {
            run_long_term_memory_refresh_strict(
                http,
                llm,
                refresh_context,
                ctx.chat_id,
                ctx.pressure,
                ctx.profile,
            )
        } else {
            run_long_term_memory_refresh(
                http,
                llm,
                refresh_context,
                ctx.chat_id,
                ctx.pressure,
                ctx.profile,
            )
        };
        let outcome = if ctx.strict_model_contract {
            match outcome {
                LongTermMemoryRefreshOutcome::Failed { error, .. } => return Err(error),
                outcome => outcome,
            }
        } else {
            outcome
        };
        let mut mutations = Vec::new();
        let mut preconditions = Vec::new();
        match &outcome {
            LongTermMemoryRefreshOutcome::Deferred {
                previous_state,
                next_state,
            }
            | LongTermMemoryRefreshOutcome::Failed {
                previous_state,
                next_state,
                ..
            } => {
                if let Some(mutation) = long_term_extraction_state_mutation(
                    ctx.chat_id,
                    previous_state.as_ref(),
                    next_state,
                )? {
                    mutations.push(mutation);
                }
            }
            LongTermMemoryRefreshOutcome::Processed {
                previous_state,
                next_state,
                apply_report,
                ..
            } => {
                if !apply_report.planned_skill_mutations.is_empty()
                    || !apply_report.accepted_skill_writes.is_empty()
                {
                    return Err(Error::config(
                        "runtime_skill_owner_plan",
                        "post-turn procedural extraction requires an explicit typed creation ref and owning scope",
                    ));
                }
                planning_long_term.stage_delete_ids(&apply_report.deleted_entry_ids)?;
                self.validate_long_term_entry_subject_visibility_registry_membership(
                    &apply_report.accepted_entries,
                )?;
                planning_long_term.stage_entries(&apply_report.accepted_entries)?;
                let long_term_plan = planning_long_term.into_plan(
                    &self.config.memory_space_id,
                    &self.config.memory_space_id,
                    self.config.store_platform.as_ref().ok_or_else(|| {
                        Error::config("long_term_version_plan", "store platform is required")
                    })?,
                    self.runtime_budget()
                        .governed_state_budget
                        .max_retained_long_term_revisions_per_owner,
                )?;
                let facet_index_mutations = self
                    .plan_long_term_facet_index_mutations_for_store_mutations(
                        &long_term_plan.mutations,
                        &long_term_plan.preconditions,
                    )?;
                mutations.extend(long_term_plan.mutations);
                merge_json_preconditions(&mut preconditions, long_term_plan.preconditions)?;
                mutations.extend(facet_index_mutations.mutations);
                merge_json_preconditions(&mut preconditions, facet_index_mutations.preconditions)?;
                if let Some(mutation) = long_term_extraction_state_mutation(
                    ctx.chat_id,
                    previous_state.as_ref(),
                    next_state,
                )? {
                    mutations.push(mutation);
                }
            }
        }
        Ok((
            outcome,
            MemoryStoreMutationPlan {
                mutations,
                preconditions,
                blob_preconditions: Vec::new(),
            },
        ))
    }

    pub(super) fn plan_long_term_extraction_transaction(
        &self,
        extraction: &ParsedLongTermMemoryExtraction,
        now_secs: u64,
    ) -> Result<MemoryLongTermExtractionTransactionPlan> {
        validate_public_memory_write_authority(&MemoryWriteRequest::LongTermExtraction {
            extraction: extraction.clone(),
        })?;
        self.validate_long_term_draft_subject_visibility_registry_membership(&extraction.upserts)?;
        let store = self.governed_fact_view();
        let planning_store = PlanningLongTermMemoryStore::new(
            &store,
            &self.config.scoped_runtime.actor_subject_id,
            self.long_term_sources(None),
        )?;
        let mut changed = 0usize;
        for slot in &extraction.deletes {
            if let Some(scope) = &slot.scope {
                self.validate_draft_partition(&MemorySubjectVisibilityPolicy::Private(
                    scope.clone(),
                ))?;
            }
            let Some(id) = slot.stable_id() else {
                continue;
            };
            if planning_store.delete(&id)? {
                changed = changed.saturating_add(1);
            }
        }

        let shared_fact_governance = if extraction.upserts.is_empty() {
            None
        } else {
            let mut context = SharedFactWriteGovernanceContext::new(
                self.config.memory_space_id.clone(),
                self.config.scoped_runtime.mounted_subject_id.clone(),
                self.config.scoped_runtime.actor_subject_id.clone(),
                SharedMemoryWriteSource::Extraction,
            );
            context.relationship_id = self
                .config
                .scoped_runtime
                .relationship_scope
                .as_ref()
                .map(|scope| scope.relationship_id.clone());
            let plan = plan_governed_shared_memory_in_space(
                &planning_store,
                &extraction.upserts,
                now_secs,
                context,
            )?;
            self.reject_reported_subject_visibility_transition(&plan.outcome)?;
            planning_store.stage_governed_evidence_refs(&plan.accepted_drafts)?;
            planning_store.stage_entries(&plan.accepted_entries)?;
            changed = changed.saturating_add(plan.outcome.changed);
            Some(plan.outcome)
        };
        let owner_plan = planning_store.into_plan(
            &self.config.memory_space_id,
            &self.config.memory_space_id,
            self.config.store_platform.as_ref().ok_or_else(|| {
                Error::config("long_term_version_plan", "store platform is required")
            })?,
            self.runtime_budget()
                .governed_state_budget
                .max_retained_long_term_revisions_per_owner,
        )?;
        let facet_plan = self.plan_long_term_facet_index_mutations_for_store_mutations(
            &owner_plan.mutations,
            &owner_plan.preconditions,
        )?;
        let mut mutation_plan = owner_plan;
        mutation_plan.merge(facet_plan)?;
        let MemoryStoreMutationPlan {
            mutations,
            preconditions,
            blob_preconditions: _,
        } = mutation_plan;

        Ok(MemoryLongTermExtractionTransactionPlan {
            changed,
            shared_fact_governance,
            mutations,
            preconditions,
        })
    }
}

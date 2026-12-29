#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    pub(super) fn build_recall_operation_authority_snapshot(
        &self,
        lifecycle: &RuntimeLifecycleReport,
        temporal_operation: crate::MemoryRecallTemporalOperation,
        requested_limit: usize,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<RecallOperationAuthoritySnapshot> {
        let governed = runtime_budget.governed_state_budget;
        let ceilings = crate::GovernedRecallBudgetSafeCeilingsV1 {
            max_validity_joins: checked_safe_count(
                "recall_operation_authority",
                governed.max_validity_joins,
            )?,
            max_lineage_depth: checked_safe_count(
                "recall_operation_authority",
                governed.max_lineage_depth,
            )?,
            max_as_of_candidates: checked_safe_count(
                "recall_operation_authority",
                governed.max_as_of_candidates,
            )?,
            max_obsolete_decisions: checked_safe_count(
                "recall_operation_authority",
                governed.max_obsolete_decisions,
            )?,
            max_procedural_candidates: checked_safe_count(
                "recall_operation_authority",
                governed.max_procedural_candidates,
            )?,
            max_premises_per_skill: checked_safe_count(
                "recall_operation_authority",
                governed.max_premises_per_skill,
            )?,
            max_premise_evidence_reads: checked_safe_count(
                "recall_operation_authority",
                governed.max_premise_evidence_reads,
            )?,
            effective_selected_candidates: checked_safe_count(
                "recall_operation_authority",
                requested_limit.max(1).min(
                    runtime_budget
                        .recall_delivery_budget
                        .max_selected_candidates,
                ),
            )?,
        };
        let capability_catalog_identity =
            crate::capability_snapshot::platform_capability_snapshot_identity(&self.capabilities);
        let budget_report_identity = runtime_budget.report_id.clone();
        let profile_entry = profile_capability_catalog()
            .iter()
            .find(|entry| entry.profile == self.config.profile)
            .copied()
            .ok_or_else(|| {
                Error::config(
                    "recall_operation_authority",
                    "runtime profile lacks governed-state participation authority",
                )
            })?;
        if matches!(
            temporal_operation,
            crate::MemoryRecallTemporalOperation::HistoricalAsOf { .. }
        ) && !profile_entry.historical_as_of_recall_allowed
        {
            return Err(Error::config(
                "governed_historical_recall",
                "runtime profile does not participate in historical as-of recall",
            ));
        }
        let registry_validation = self.config.subject_registry.validate_contract();
        if !registry_validation.accepted {
            return Err(Error::config(
                "recall_operation_authority",
                "subject registry failed its existing contract",
            ));
        }
        let runtime_validation = self
            .config
            .scoped_runtime
            .validate_against_registry(&self.config.subject_registry);
        if !runtime_validation.accepted {
            return Err(Error::config(
                "recall_operation_authority",
                "subject-scoped runtime failed its existing contract",
            ));
        }
        let mounted_subject = self
            .config
            .subject_registry
            .subject(&self.config.scoped_runtime.mounted_subject_id)
            .ok_or_else(|| {
                Error::config(
                    "recall_operation_authority",
                    "mounted subject is absent after registry validation",
                )
            })?;
        if matches!(mounted_subject.kind, SubjectKind::AgentPersona)
            && mounted_subject.soul_binding.is_none()
        {
            return Err(Error::config(
                "recall_operation_authority",
                "agent persona is missing its existing Soul binding",
            ));
        }
        let mut soul_surfaces = mounted_subject
            .soul_binding
            .as_ref()
            .map(|binding| {
                binding
                    .surfaces
                    .iter()
                    .map(|surface| surface.label())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        soul_surfaces.sort_unstable();
        soul_surfaces.dedup();
        let resource_snapshot_bytes = serde_json::to_vec(&runtime_budget.resource_snapshot)
            .map_err(|error| Error::config("recall_operation_authority", error.to_string()))?;
        let resource_observation_identity = crate::governed_report::domain_separated_sha256(
            "beetle_memory_resource_observation_identity_v1",
            &[resource_snapshot_bytes.as_slice()],
        );
        let privacy_soul_bytes = serde_json::to_vec(&(
            (
                lifecycle.event_id.as_str(),
                runtime_budget.report_id.as_str(),
                resource_observation_identity,
                &lifecycle.admission,
            ),
            (
                self.config.privacy_policy.prompt_projection_allowed,
                self.config.privacy_policy.private_plane_projection_allowed,
                self.config.privacy_policy.operator_inspection_allowed,
                self.config.privacy_policy.export_allowed,
                self.config.privacy_policy.import_allowed,
            ),
            (
                self.config.memory_space_id.as_str(),
                self.config.scoped_runtime.mounted_subject_id.as_str(),
                self.config.scoped_runtime.actor_subject_id.as_str(),
                &self.config.scoped_runtime.relationship_scope,
                &mounted_subject.kind,
                &mounted_subject.lifecycle_state,
                &mounted_subject.visibility,
                (
                    mounted_subject
                        .soul_binding
                        .as_ref()
                        .map(|binding| binding.soul_id.as_str()),
                    mounted_subject
                        .soul_binding
                        .as_ref()
                        .map(|binding| binding.owner_subject_id.as_str()),
                    soul_surfaces,
                ),
            ),
        ))
        .map_err(|error| Error::config("recall_operation_authority", error.to_string()))?;
        let private_admission_commitment =
            crate::RecallPrivateAdmissionCommitmentRef::derive(&[privacy_soul_bytes.as_slice()]);
        let transport = self
            .capabilities
            .governed_state
            .runtime_skill_recall_transport;
        let safe_view = crate::RecallOperationAuthoritySafeViewV1::new(
            private_admission_commitment,
            temporal_operation,
            self.config.profile,
            crate::PLATFORM_CAPABILITY_SNAPSHOT_SCHEMA.to_string(),
            capability_catalog_identity,
            budget_report_identity,
            ceilings,
            transport,
        );
        Ok(RecallOperationAuthoritySnapshot {
            safe_view,
            lifecycle_token: lifecycle.event_id.clone(),
            runtime_budget: runtime_budget.clone(),
            operation_time: lifecycle.started_at_unix_secs,
            profile_entry,
        })
    }
}

pub(super) fn public_safe_runtime_skill_delivery_views(
    items: &[MaterializedRuntimeSkillProjection],
) -> Result<Vec<ProceduralMemoryDeliveryView>> {
    let mut views = items
        .iter()
        .filter(|item| {
            !item
                .report
                .drop_reasons
                .contains(&RuntimeSkillDeliveryDropReason::PrivacyBlocked)
        })
        .map(|item| {
            Ok(ProceduralMemoryDeliveryView {
                candidate_ref: runtime_skill_projection_candidate_ref(&item.plan)?,
                matched: item.report.matched,
                selected: item.report.selected,
                rendered: item.report.rendered,
                drop_reasons: item.report.drop_reasons.clone(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    for view in &mut views {
        view.drop_reasons.sort();
        view.drop_reasons.dedup();
    }
    views.sort_by(|left, right| left.candidate_ref.cmp(&right.candidate_ref));
    if views
        .windows(2)
        .any(|pair| pair[0].candidate_ref == pair[1].candidate_ref)
    {
        return Err(Error::config(
            "governed_recall_safe_report",
            "procedural safe candidate refs are not unique",
        ));
    }
    Ok(views)
}

pub(super) fn safe_owner_revision_ref(
    owner_revision_ref: &bm_core::memory::GovernedOwnerRevisionRef,
) -> Result<crate::GovernedOwnerRevisionSafeRef> {
    let bytes = serde_json::to_vec(owner_revision_ref)
        .map_err(|error| Error::config("governed_recall_safe_report", error.to_string()))?;
    Ok(crate::GovernedOwnerRevisionSafeRef::derive(&[
        bytes.as_slice()
    ]))
}

pub(super) fn checked_increment(stage: &'static str, value: &mut u64, amount: u64) -> Result<()> {
    *value = value
        .checked_add(amount)
        .ok_or_else(|| Error::config(stage, "safe report count overflow"))?;
    Ok(())
}

pub(super) fn build_governed_safe_reports(
    authority: &RecallOperationAuthoritySnapshot,
    immutable_session: &RecallImmutableSessionBinding,
    long_term: &MaterializedLongTermRecallClosure,
    procedural: &[MaterializedRuntimeSkillProjection],
    delivery_report: &MemoryRecallDeliveryReport,
) -> Result<(
    crate::GovernedRecallPublicReportV1,
    crate::GovernedRecallOperatorReportV1,
)> {
    immutable_session.validate_for(authority.safe_view.temporal_operation)?;
    validate_materialized_long_term_recall_closure(
        long_term,
        authority.safe_view.temporal_operation(),
        delivery_report,
    )?;
    let mut long_term_render_decisions = BTreeMap::new();
    let mut long_term_capsules = BTreeMap::new();
    for owner_ref in long_term.owner_states.keys() {
        let candidate_id = governed_memory_recall_candidate_id(owner_ref);
        for decision in delivery_report
            .render_decisions
            .iter()
            .filter(|decision| decision.candidate_id == candidate_id)
        {
            if long_term_render_decisions
                .insert(candidate_id.clone(), decision)
                .is_some()
            {
                return Err(Error::config(
                    "governed_recall_safe_report",
                    "long-term render decision is not unique",
                ));
            }
        }
        for capsule in delivery_report
            .rendered_capsules
            .iter()
            .filter(|capsule| capsule.candidate_id == candidate_id)
        {
            if long_term_capsules
                .insert(candidate_id.clone(), capsule)
                .is_some()
            {
                return Err(Error::config(
                    "governed_recall_safe_report",
                    "long-term rendered capsule is not unique",
                ));
            }
        }
    }
    let mut eligibility_counts = crate::empty_eligibility_counts();
    for (eligibility, count) in &long_term.eligibility_report.eligibility_counts {
        eligibility_counts.insert(*eligibility, *count);
    }
    let mut reason_counts = crate::empty_reason_counts();
    for (reason, count) in &long_term.eligibility_report.reason_counts {
        reason_counts.insert(*reason, *count);
    }

    let mut validity_candidate_bindings = Vec::with_capacity(long_term.owner_states.len());
    let mut dynamic_state = Vec::with_capacity(long_term.owner_states.len());
    let mut bounded_lineage_items = BTreeSet::new();
    let mut lineage_item_count = 0u64;
    let mut lineage_failures = Vec::new();
    for state in long_term.owner_states.values() {
        let decision = &state.selected_decision;
        let candidate_ref = safe_owner_revision_ref(&decision.owner_revision_ref)?;
        let matched = delivery_report.selection_decisions.iter().any(|delivery| {
            delivery.owner_ref.as_ref() == Some(&decision.owner_revision_ref.owner_ref)
        });
        let selected = delivery_report.selection_decisions.iter().any(|delivery| {
            delivery.owner_ref.as_ref() == Some(&decision.owner_revision_ref.owner_ref)
                && delivery.selected
        });
        let delivery_candidate_id =
            governed_memory_recall_candidate_id(&decision.owner_revision_ref.owner_ref);
        let rendered = long_term_render_decisions
            .get(&delivery_candidate_id)
            .is_some_and(|decision| decision.rendered)
            && long_term_capsules.contains_key(&delivery_candidate_id);
        let mut suppression_reasons = decision.reasons.clone();
        suppression_reasons.sort();
        suppression_reasons.dedup();
        validity_candidate_bindings.push(crate::GovernedCandidateSafeBindingV1 {
            candidate_ref: candidate_ref.clone(),
            eligibility: decision.eligibility,
            primary_reason: decision.primary_reason,
            suppression_reasons,
            matched,
            selected,
            rendered,
        });
        dynamic_state.push(crate::GovernedDynamicStateSafeDecisionV1 {
            owner_revision: candidate_ref,
            current_eligibility: state.dynamic_state_resolution.current_decision.eligibility,
            as_of_eligibility: state
                .dynamic_state_resolution
                .as_of_decision
                .as_ref()
                .map(|as_of| as_of.eligibility),
            conflict_count: state.dynamic_state_resolution.conflict_count,
            unknown_count: state.dynamic_state_resolution.unknown_count,
        });
        if let Some(lineage) = state.lineage_report.as_ref() {
            checked_increment(
                "governed_recall_safe_report",
                &mut lineage_item_count,
                checked_safe_count("governed_recall_safe_report", lineage.items.len())?,
            )?;
            lineage_failures.extend(lineage.failures.iter().copied());
            for item in &lineage.items {
                bounded_lineage_items.insert(crate::GovernedLineageSafeItemV1 {
                    owner_revision: safe_owner_revision_ref(&item.owner_revision_ref)?,
                    predecessor: item
                        .predecessor
                        .as_ref()
                        .map(safe_owner_revision_ref)
                        .transpose()?,
                    successor: item
                        .successor
                        .as_ref()
                        .map(safe_owner_revision_ref)
                        .transpose()?,
                });
            }
        }
    }
    validity_candidate_bindings.sort_by(|left, right| left.candidate_ref.cmp(&right.candidate_ref));
    dynamic_state.sort_by(|left, right| left.owner_revision.cmp(&right.owner_revision));

    let (
        cycle_count,
        gap_count,
        scope_mismatch_count,
        privacy_mismatch_count,
        depth_exceeded_count,
    ) = crate::lineage_failure_counts(lineage_failures)
        .ok_or_else(|| Error::config("governed_recall_safe_report", "lineage count overflow"))?;
    let lineage_failure_total = cycle_count
        .checked_add(gap_count)
        .and_then(|total| total.checked_add(scope_mismatch_count))
        .and_then(|total| total.checked_add(privacy_mismatch_count))
        .and_then(|total| total.checked_add(depth_exceeded_count))
        .ok_or_else(|| Error::config("governed_recall_safe_report", "lineage count overflow"))?;
    let lineage = crate::GovernedLineageSafeSummaryV1 {
        item_count: lineage_item_count,
        cycle_count,
        gap_count,
        scope_mismatch_count,
        privacy_mismatch_count,
        depth_exceeded_count,
        complete: lineage_failure_total == 0,
    };

    let mut source_counts = crate::empty_premise_source_counts();
    let mut decision_counts = crate::empty_premise_decision_counts();
    let mut required_failure_count = 0u64;
    for item in procedural {
        let premise = item.plan.premise_report();
        checked_increment(
            "governed_recall_safe_report",
            &mut required_failure_count,
            premise.required_failure_count,
        )?;
        for premise_item in &premise.items {
            checked_increment(
                "governed_recall_safe_report",
                source_counts
                    .get_mut(&premise_item.source)
                    .expect("premise source exact map"),
                1,
            )?;
            checked_increment(
                "governed_recall_safe_report",
                decision_counts
                    .get_mut(&premise_item.decision)
                    .expect("premise decision exact map"),
                1,
            )?;
        }
    }
    let premise = crate::PremiseSafeSummaryV1 {
        source_counts,
        decision_counts,
        required_failure_count,
    };
    let procedural_delivery = public_safe_runtime_skill_delivery_views(procedural)?;
    let privacy_suppression_count = *reason_counts
        .get(&GovernedRecallEligibilityReason::PrivacyBlocked)
        .expect("reason exact map");
    let profile_suppression_count = *reason_counts
        .get(&GovernedRecallEligibilityReason::ProfileBlocked)
        .expect("reason exact map");
    let budget_suppression_count = *reason_counts
        .get(&GovernedRecallEligibilityReason::BudgetBlocked)
        .expect("reason exact map");
    let public_report = crate::GovernedRecallPublicReportV1 {
        schema: crate::GOVERNED_RECALL_PUBLIC_REPORT_SCHEMA_V1.to_string(),
        authority: authority.safe_view.clone(),
        eligibility_counts,
        reason_counts,
        dynamic_state,
        lineage,
        premise,
        procedural_delivery,
        validity_candidate_bindings,
        privacy_suppression_count,
        profile_suppression_count,
        budget_suppression_count,
        integrity_failures: Vec::new(),
    };
    let public_failures = public_report.validate_contract();
    if !public_failures.is_empty() {
        return Err(Error::config(
            "governed_recall_safe_report",
            format!("public safe report failed contract: {public_failures:?}"),
        ));
    }

    let receipt_bytes = serde_json::to_vec(&(
        authority.safe_view.authority_ref().as_str(),
        authority.lifecycle_token.as_str(),
        authority.safe_view.temporal_operation,
        immutable_session.receipt.state_digest.as_str(),
        checked_safe_count(
            "governed_recall_safe_report",
            usize::try_from(immutable_session.receipt.json_doc_count).unwrap_or(usize::MAX),
        )?,
        checked_safe_count(
            "governed_recall_safe_report",
            usize::try_from(immutable_session.receipt.blob_count).unwrap_or(usize::MAX),
        )?,
        checked_safe_count(
            "governed_recall_safe_report",
            usize::try_from(immutable_session.receipt.event_count).unwrap_or(usize::MAX),
        )?,
        checked_safe_count(
            "governed_recall_safe_report",
            usize::try_from(immutable_session.receipt.entry_count).unwrap_or(usize::MAX),
        )?,
        checked_safe_count(
            "governed_recall_safe_report",
            usize::try_from(immutable_session.receipt.json_bytes).unwrap_or(usize::MAX),
        )?,
        checked_safe_count(
            "governed_recall_safe_report",
            usize::try_from(immutable_session.receipt.blob_bytes).unwrap_or(usize::MAX),
        )?,
    ))
    .map_err(|error| Error::config("governed_recall_safe_report", error.to_string()))?;
    let store_snapshot_receipt =
        crate::RecallStoreSnapshotReceiptRef::derive(&[receipt_bytes.as_slice()]);
    let operator_payload = crate::GovernedRecallOperatorReportPayloadV1 {
        schema: crate::GOVERNED_RECALL_OPERATOR_REPORT_SCHEMA_V1.to_string(),
        public_report: public_report.clone(),
        store_snapshot_receipt,
        bounded_lineage_items: bounded_lineage_items.into_iter().collect(),
        manifest_verified: immutable_session.exact_closure().manifest_verified,
        read_set_exact: immutable_session.exact_closure().read_set_exact,
        session_open_count: immutable_session.exact_closure().session_open_count,
        receipt_count: immutable_session.exact_closure().receipt_count,
    };
    let operator_report = crate::GovernedRecallOperatorReportV1::from_payload(operator_payload);
    let operator_failures = operator_report.validate_contract();
    if !operator_failures.is_empty() {
        return Err(Error::config(
            "governed_recall_safe_report",
            format!("operator safe report failed contract: {operator_failures:?}"),
        ));
    }
    Ok((public_report, operator_report))
}

pub(super) fn validate_materialized_long_term_recall_closure(
    closure: &MaterializedLongTermRecallClosure,
    temporal_operation: crate::MemoryRecallTemporalOperation,
    delivery_report: &MemoryRecallDeliveryReport,
) -> Result<()> {
    if !closure.eligibility_report.validate_contract().accepted
        || closure.eligibility_report.decisions.len() != closure.owner_states.len()
    {
        return Err(Error::config(
            "production_recall_closure",
            "canonical long-term eligibility closure is invalid",
        ));
    }

    let expected_eligibility = match temporal_operation {
        crate::MemoryRecallTemporalOperation::Current => GovernedRecallEligibility::EligibleCurrent,
        crate::MemoryRecallTemporalOperation::HistoricalAsOf { .. } => {
            GovernedRecallEligibility::EligibleHistoricalAsOf
        }
    };
    let eligibility_decisions = closure
        .eligibility_report
        .decisions
        .iter()
        .map(|decision| (decision.owner_revision_ref.clone(), decision))
        .collect::<BTreeMap<_, _>>();

    for (owner_ref, state) in &closure.owner_states {
        let owner_revision_ref = state.projection.material.owner_revision_ref();
        if owner_ref != &state.projection.material.owner_ref
            || !state.projection.material.validate_contract().accepted
            || !state
                .projection
                .validity
                .validate_for(&owner_revision_ref)
                .accepted
            || !state.dynamic_state_resolution.validate_contract().accepted
            || state.dynamic_state_resolution.validity != state.projection.validity
            || state.selected_decision.owner_revision_ref != owner_revision_ref
            || eligibility_decisions.get(&owner_revision_ref).copied()
                != Some(&state.selected_decision)
        {
            return Err(Error::config(
                "production_recall_closure",
                "long-term owner, revision, dynamic state, or eligibility binding drifted",
            ));
        }
        match temporal_operation {
            crate::MemoryRecallTemporalOperation::Current => {
                if closure.eligibility_report.as_of_time.is_some()
                    || state.lineage_report.is_some()
                    || state.dynamic_state_resolution.as_of_decision.is_some()
                    || *state.selected_decision != state.dynamic_state_resolution.current_decision
                    || !matches!(
                        state.selected_decision.eligibility,
                        GovernedRecallEligibility::EligibleCurrent
                            | GovernedRecallEligibility::Excluded
                    )
                {
                    return Err(Error::config(
                        "production_recall_closure",
                        "current long-term closure contains historical authority",
                    ));
                }
            }
            crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time } => {
                let Some(lineage_report) = state.lineage_report.as_ref() else {
                    return Err(Error::config(
                        "production_recall_closure",
                        "historical long-term closure omitted lineage authority",
                    ));
                };
                if closure.eligibility_report.as_of_time != Some(as_of_time)
                    || !lineage_report.validate_contract().accepted
                    || !lineage_report.complete
                    || state.dynamic_state_resolution.as_of_decision.as_ref()
                        != Some(state.selected_decision.as_ref())
                    || state.selected_decision.effective_time != as_of_time
                    || !matches!(
                        state.selected_decision.eligibility,
                        GovernedRecallEligibility::EligibleHistoricalAsOf
                            | GovernedRecallEligibility::Excluded
                    )
                {
                    return Err(Error::config(
                        "production_recall_closure",
                        "historical long-term closure temporal or lineage binding drifted",
                    ));
                }
            }
        }
    }

    let declared_selected = delivery_report
        .selection_decisions
        .iter()
        .filter(|decision| decision.selected)
        .map(|decision| decision.candidate_id.as_str())
        .collect::<BTreeSet<_>>();
    let reported_selected = delivery_report
        .selected_candidate_ids
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    if declared_selected != reported_selected
        || declared_selected.len() != delivery_report.selected_candidate_ids.len()
    {
        return Err(Error::config(
            "production_recall_closure",
            "final recall selection is not an exact unique set",
        ));
    }

    let mut long_term_selection_candidates = BTreeSet::new();
    let mut long_term_selection_owners = BTreeSet::new();

    for decision in &delivery_report.selection_decisions {
        let Some(owner_ref) = decision.owner_ref.as_ref() else {
            continue;
        };
        if owner_ref.owner_plane != GovernedMemoryOwnerPlane::LongTerm {
            continue;
        }
        let Some(state) = closure.owner_states.get(owner_ref) else {
            return Err(Error::config(
                "production_recall_closure",
                "final long-term selection references an unknown canonical owner",
            ));
        };
        if decision.candidate_id != governed_memory_recall_candidate_id(owner_ref)
            || !long_term_selection_candidates.insert(decision.candidate_id.as_str())
            || !long_term_selection_owners.insert(owner_ref)
            || decision.selected && state.selected_decision.eligibility != expected_eligibility
        {
            return Err(Error::config(
                "production_recall_closure",
                "final long-term selection differs from canonical eligibility",
            ));
        }
    }

    let long_term_candidates = closure
        .owner_states
        .keys()
        .map(governed_memory_recall_candidate_id)
        .collect::<BTreeSet<_>>();
    let mut long_term_render_decisions = BTreeMap::new();
    for decision in &delivery_report.render_decisions {
        if !long_term_candidates.contains(&decision.candidate_id) {
            continue;
        }
        if long_term_render_decisions
            .insert(decision.candidate_id.as_str(), decision)
            .is_some()
            || !declared_selected.contains(decision.candidate_id.as_str())
            || decision.rendered != decision.drop_reason.is_none()
        {
            return Err(Error::config(
                "production_recall_closure",
                "long-term render decision is duplicate, unselected, or malformed",
            ));
        }
    }
    for selected in declared_selected
        .iter()
        .filter(|candidate| long_term_candidates.contains::<str>(candidate))
    {
        if !long_term_render_decisions.contains_key(selected) {
            return Err(Error::config(
                "production_recall_closure",
                "selected long-term candidate is missing its unique render decision",
            ));
        }
    }

    let rendered_long_term_candidates = delivery_report
        .rendered_capsules
        .iter()
        .filter(|capsule| capsule.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm)
        .map(|capsule| capsule.candidate_id.as_str())
        .collect::<BTreeSet<_>>();
    let declared_rendered_long_term_candidates = long_term_render_decisions
        .iter()
        .filter(|(_, decision)| decision.rendered)
        .map(|(candidate_id, _)| *candidate_id)
        .collect::<BTreeSet<_>>();
    if rendered_long_term_candidates != declared_rendered_long_term_candidates
        || rendered_long_term_candidates.len()
            != delivery_report
                .rendered_capsules
                .iter()
                .filter(|capsule| {
                    capsule.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm
                })
                .count()
    {
        return Err(Error::config(
            "production_recall_closure",
            "long-term render decisions and capsules are not an exact unique set",
        ));
    }

    for capsule in &delivery_report.rendered_capsules {
        if capsule.owner_ref.owner_plane != GovernedMemoryOwnerPlane::LongTerm {
            continue;
        }
        let Some(state) = closure.owner_states.get(&capsule.owner_ref) else {
            return Err(Error::config(
                "production_recall_closure",
                "rendered long-term capsule references an unknown canonical owner",
            ));
        };
        if capsule.candidate_id != governed_memory_recall_candidate_id(&capsule.owner_ref)
            || state.selected_decision.eligibility != expected_eligibility
            || !declared_selected.contains(capsule.candidate_id.as_str())
        {
            return Err(Error::config(
                "production_recall_closure",
                "rendered long-term capsule differs from final canonical selection",
            ));
        }
    }
    Ok(())
}

pub(super) struct MaterializedGovernedLongTermMemoryReadView<'a> {
    pub(super) runtime: &'a MemoryRuntime,
    pub(super) inner: &'a RecallReadView,
    pub(super) owner_states: &'a BTreeMap<GovernedMemoryOwnerRef, MaterializedLongTermRecallState>,
    pub(super) temporal_operation: crate::MemoryRecallTemporalOperation,
    pub(super) operation_time: u64,
    pub(super) visible_cache:
        std::sync::OnceLock<(Vec<LongTermMemoryEntry>, BTreeMap<String, usize>)>,
}

impl MaterializedGovernedLongTermMemoryReadView<'_> {
    fn visible_entries_cache(
        &self,
    ) -> Result<&(Vec<LongTermMemoryEntry>, BTreeMap<String, usize>)> {
        if let Some(cached) = self.visible_cache.get() {
            return Ok(cached);
        }
        let entries = self.runtime.materialized_visible_long_term_entries(
            self.inner,
            self.owner_states,
            self.temporal_operation,
        )?;
        let mut by_id = BTreeMap::new();
        for (idx, entry) in entries.iter().enumerate() {
            by_id.entry(entry.id.clone()).or_insert(idx);
        }
        let _ = self.visible_cache.set((entries, by_id));
        Ok(self.visible_cache.get().expect("visible cache initialized"))
    }
}

impl LongTermMemoryReadStore for MaterializedGovernedLongTermMemoryReadView<'_> {
    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        let visible = self.visible_entries_cache()?.0.clone();
        Ok(bm_core::memory::filter_and_rank_long_term_entries(
            visible,
            query,
            source_chat_id,
            self.operation_time,
            Some(limit.min(MAX_LONG_TERM_MEMORY_ITEMS)),
        ))
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        let (entries, by_id) = self.visible_entries_cache()?;
        Ok(by_id.get(id).map(|&idx| entries[idx].clone()))
    }

    fn query(&self, query: &LongTermMemoryQuery) -> Result<Vec<LongTermMemoryEntry>> {
        let visible = self.visible_entries_cache()?.0.clone();
        Ok(query.filter_sort_entries(visible, self.operation_time))
    }

    fn query_all(&self, query: &LongTermMemoryQuery) -> Result<Vec<LongTermMemoryEntry>> {
        let visible = self.visible_entries_cache()?.0.clone();
        Ok(query.filter_sort_all_entries(visible, self.operation_time))
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        let mut visible = self.visible_entries_cache()?.0.clone();
        visible.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
        visible.truncate(limit.min(MAX_LONG_TERM_MEMORY_ITEMS));
        Ok(visible)
    }

    fn count(&self) -> Result<usize> {
        Ok(self.visible_entries_cache()?.0.len())
    }
}

#[cfg(test)]
pub(super) fn ensure_historical_as_of_profile_participation(profile: ProfileId) -> Result<()> {
    let historical_allowed = profile_capability_catalog()
        .iter()
        .find(|entry| entry.profile == profile)
        .is_some_and(|entry| entry.historical_as_of_recall_allowed);
    if !historical_allowed {
        return Err(Error::config(
            "governed_historical_recall",
            "runtime profile does not participate in historical as-of recall",
        ));
    }
    Ok(())
}

pub(super) fn enforce_historical_obsolete_decision_budget<'a>(
    decisions: impl IntoIterator<Item = &'a GovernedRecallEligibilityDecision>,
    max_obsolete_decisions: usize,
) -> Result<()> {
    let obsolete_decision_count = decisions
        .into_iter()
        .filter(|decision| {
            decision
                .reasons
                .contains(&GovernedRecallEligibilityReason::Obsolete)
        })
        .count();
    if obsolete_decision_count > max_obsolete_decisions {
        return Err(Error::config(
            "governed_historical_recall",
            "obsolete decision count exceeds the request-pinned budget",
        ));
    }
    Ok(())
}

pub(super) const fn runtime_skill_deep_premise_sources_allowed(profile: ProfileId) -> bool {
    !matches!(
        profile,
        ProfileId::EspStandaloneMemory | ProfileId::EspEmbeddedSdk
    )
}

#[derive(Clone)]
pub(super) struct VerifiedSubjectSoulProjectionStores {
    owner: Option<SubjectSoulOwnerV1>,
    pub(super) mounted_subject_id: String,
    pub(super) core: Option<SelfAuthoredCore>,
    pub(super) ledger: Option<CoreRevisionLedger>,
    pub(super) ledger_source_redacted: bool,
    pub(super) documents: BTreeMap<(String, String), SubjectSoulOwnedDocumentV1>,
    pub(super) persona: persona_learning::VerifiedPersonaEvidenceView,
}

pub(super) struct SubjectSoulGenerationLayerMutationRequestV1 {
    pub(super) mutations: Vec<SubjectSoulGenerationLayerMutationV1>,
}

pub(super) struct SubjectSoulAutonomousPlanningBase {
    pub(super) owner: SubjectSoulOwnerV1,
    pub(super) verified: SubjectSoulVerifiedStoreRead,
    pub(super) generation: u64,
    pub(super) revision: Option<u64>,
    pub(super) include_current_generation_layers: bool,
    pub(super) selected_core: Option<SelfAuthoredCore>,
    pub(super) turn_transcript: Option<TranscriptTurnRecord>,
    pub(super) learning_controls: bm_core::memory::authorization::LearningControls,
    pub(super) persona_evidence: Option<bm_core::memory::GovernedTurnPersonaEvidenceV1>,
    pub(super) inherited_sources: Vec<bm_core::memory::SubjectSoulSourceRefV1>,
}

pub(super) struct SubjectSoulAutonomousStoreMutationInput<'a> {
    pub(super) base: &'a SubjectSoulAutonomousPlanningBase,
    pub(super) operation_id: &'a str,
    pub(super) layer_mutations: Vec<SubjectSoulGenerationLayerMutationV1>,
    pub(super) source_lineage: Vec<bm_core::memory::SubjectSoulSourceRefV1>,
    pub(super) refresh_plan: &'a SelfAuthoredCoreRefreshPlanV1,
    pub(super) additional_plan: MemoryStoreMutationPlan,
    pub(super) scope: StoreEventScope,
    pub(super) planned_at: u64,
}

pub(super) struct PostTurnPrivateGardenPlanningInput<'a> {
    pub(super) base: &'a SubjectSoulAutonomousPlanningBase,
    pub(super) http: &'a mut (dyn LlmHttpClient + 'a),
    pub(super) governance_llm: &'a (dyn CoreLlmClient + Send + Sync + 'a),
    pub(super) request: &'a MemoryTurnFinalizeRequest,
    pub(super) strict_model_contract: bool,
}

pub(super) struct ProjectionContextInput<'a> {
    pub(super) checkpoint:
        Option<&'a crate::runtime::transcript_store::compaction::StoredCheckpoint>,
    pub(super) request: &'a MemoryProjectionRequest,
    pub(super) lifecycle: &'a RuntimeLifecycleReport,
    pub(super) runtime_budget: &'a RuntimeBudgetReport,
    pub(super) operation_time: u64,
    pub(super) user_local_time: Option<&'a crate::UserLocalTimeContext>,
    pub(super) host_environment: Option<&'a bm_core::memory::HostEnvironmentSnapshot>,
    pub(super) subject_soul_selector: Option<&'a SubjectSoulReadSelectorV1>,
    pub(super) subject_soul_read: Option<&'a SubjectSoulVerifiedStoreRead>,
    pub(super) subject_working_continuity: Option<&'a bm_core::memory::SubjectWorkingContinuityV1>,
    pub(super) brief_episodic_pulses: Option<usize>,
}

pub(super) struct PostTurnSelfRuntimePlan {
    pub(super) refresh_plan: SelfAuthoredCoreRefreshPlanV1,
    pub(super) layer_mutations: Vec<SubjectSoulGenerationLayerMutationV1>,
    pub(super) planned_effects: Vec<SelfRuntimePlannedEffectV1>,
    pub(super) source_lineage: Vec<bm_core::memory::SubjectSoulSourceRefV1>,
}

pub(super) struct PostTurnSelfRuntimePlanningInput<'a> {
    pub(super) base: &'a SubjectSoulAutonomousPlanningBase,
    pub(super) operation_id: &'a str,
    pub(super) initial_effects: Vec<SelfRuntimePlannedEffectV1>,
    pub(super) http: &'a mut (dyn LlmHttpClient + 'a),
    pub(super) governance_llm: &'a (dyn CoreLlmClient + Send + Sync + 'a),
    pub(super) request: &'a MemoryTurnFinalizeRequest,
}

pub(super) struct VerifiedSubjectSoulRelationshipRuntimeStore<'a> {
    pub(super) mounted_subject_id: &'a str,
    pub(super) verified: Option<&'a SubjectSoulVerifiedStoreRead>,
}

impl SubjectSoulRelationshipRuntimeReadStore for VerifiedSubjectSoulRelationshipRuntimeStore<'_> {
    fn get(
        &self,
        mounted_subject_id: &str,
        relationship_id: &str,
    ) -> Result<Option<SubjectSoulRelationshipRuntimeInputV1>> {
        if mounted_subject_id != self.mounted_subject_id {
            return Err(Error::config(
                "subject_soul_relationship_runtime_read",
                "relationship runtime read escaped the mounted Soul owner",
            ));
        }
        let Some(verified) = self.verified else {
            return Ok(None);
        };
        let mut input = verified
            .relationship_runtime_input(relationship_id)
            .map_err(SubjectSoulStoreFailure::into_store_error)?;
        let source_available = match &verified.outcome {
            SubjectSoulReadOutcomeV1::Verified { view } => {
                view.source_read_availability.permits_content()
            }
            SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. } => true,
            _ => false,
        };
        if !source_available {
            if let Some(input) = &mut input {
                // The independently governed relationship constitution remains
                // authoritative; withdrawn Soul material cannot mediate it.
                input.current_material = None;
                input.stored_projection = None;
            }
        }
        Ok(input)
    }
}

impl VerifiedSubjectSoulProjectionStores {
    pub(super) fn empty(mounted_subject_id: &str) -> Self {
        Self {
            owner: None,
            mounted_subject_id: mounted_subject_id.to_string(),
            core: None,
            ledger: None,
            ledger_source_redacted: false,
            documents: BTreeMap::new(),
            persona: persona_learning::VerifiedPersonaEvidenceView::empty(mounted_subject_id),
        }
    }

    pub(super) fn from_verified_read(
        mounted_subject_id: &str,
        owner: &SubjectSoulOwnerV1,
        read: &SubjectSoulVerifiedStoreRead,
        include_current_generation_layers: bool,
        selected_core: Option<SelfAuthoredCore>,
    ) -> Result<Self> {
        let mut documents = BTreeMap::new();
        if include_current_generation_layers {
            for ((namespace, physical_key), value) in &read.closure_documents {
                if !is_subject_soul_generation_layer_namespace(namespace) {
                    continue;
                }
                let document = serde_json::from_value::<SubjectSoulOwnedDocumentV1>(value.clone())
                    .map_err(|error| {
                        Error::config(
                            "subject_soul_projection_read",
                            format!("protected Soul document envelope is invalid: {error}"),
                        )
                    })?;
                document.validate_contract().map_err(|error| {
                    Error::config("subject_soul_projection_read", error.to_string())
                })?;
                if document.memory_space_id != owner.memory_space_id
                    || document.subject_id != owner.subject_id
                    || document.soul_id != owner.soul_id
                    || document.namespace != *namespace
                    || document.physical_key != *physical_key
                {
                    return Err(Error::config(
                        "subject_soul_projection_read",
                        "protected Soul document escaped its verified owner/address",
                    ));
                }
                if documents
                    .insert((namespace.clone(), physical_key.clone()), document)
                    .is_some()
                {
                    return Err(Error::config(
                        "subject_soul_projection_read",
                        "protected Soul closure contains a duplicate address",
                    ));
                }
            }
        }
        Ok(Self {
            owner: Some(owner.clone()),
            mounted_subject_id: mounted_subject_id.to_string(),
            core: selected_core,
            ledger: include_current_generation_layers
                .then(|| {
                    read.current_ledger.as_ref().map(|ledger| {
                        read.manifest.as_ref().map_or_else(
                            || ledger.clone(),
                            |manifest| {
                                bm_core::memory::source_governance_ledger_view_v1(
                                    ledger,
                                    &manifest.source_review,
                                )
                            },
                        )
                    })
                })
                .flatten(),
            ledger_source_redacted: read
                .manifest
                .as_ref()
                .is_some_and(|manifest| !manifest.source_review.withdrawn_sources.is_empty()),
            documents,
            persona: persona_learning::VerifiedPersonaEvidenceView::from_read(
                owner,
                read,
                include_current_generation_layers,
            )?,
        })
    }

    pub(super) fn get_typed<T: DeserializeOwned>(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<T>> {
        self.document(namespace, key)?
            .map(|document| {
                self.persona.mark_sources(&document.source_lineage)?;
                serde_json::from_value(document.body.clone()).map_err(|error| {
                    Error::config(
                        "subject_soul_projection_read",
                        format!("verified {namespace} document body is invalid: {error}"),
                    )
                })
            })
            .transpose()
    }

    pub(super) fn document(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<&SubjectSoulOwnedDocumentV1>> {
        let Some(owner) = self.owner.as_ref() else {
            return Ok(None);
        };
        let physical = crate::runtime::soul_store::keys::soul_layer_key(owner, namespace, key)?;
        Ok(self.documents.get(&(namespace.to_owned(), physical)))
    }

    pub(super) fn reject_write(operation: &'static str) -> Result<()> {
        Err(Error::config(
            operation,
            "verified Subject Soul projection store is immutable",
        ))
    }
}

pub(super) fn is_subject_soul_generation_layer_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        "self_model"
            | "self_authored_core"
            | "core_revision_ledger"
            | "self_continuity"
            | "relationship_portfolio"
            | "relationship_topology"
            | "autonomy_strategy"
            | "autonomy_review"
            | "inner_life"
            | "felt_significance"
            | "temperament_continuity"
            | "inner_conflict"
            | "mental_privacy"
            | "private_doc"
            | "private_garden"
            | "outer_voice"
            | "soul_turn_persona_evidence"
    )
}

pub(super) fn validate_subject_soul_generation_layer_document_body(
    layer: SubjectSoulGenerationLayerKindV1,
    document: &SubjectSoulOwnedDocumentV1,
) -> Result<()> {
    fn decode<T: DeserializeOwned>(document: &SubjectSoulOwnedDocumentV1) -> Result<()> {
        serde_json::from_value::<T>(document.body.clone())
            .map(|_| ())
            .map_err(|error| {
                Error::config(
                    "subject_soul_generation_layer_body",
                    format!("typed protected Soul layer body is invalid: {error}"),
                )
            })
    }
    match layer {
        SubjectSoulGenerationLayerKindV1::TurnPersonaEvidence => {
            let evidence: bm_core::memory::GovernedTurnPersonaEvidenceV1 =
                serde_json::from_value(document.body.clone()).map_err(|_| {
                    Error::config(
                        "subject_soul_generation_layer_body",
                        "invalid governed turn evidence",
                    )
                })?;
            evidence.validate_contract()
        }
        SubjectSoulGenerationLayerKindV1::SelfModel => decode::<SelfModel>(document),
        SubjectSoulGenerationLayerKindV1::SelfContinuity => decode::<SelfContinuity>(document),
        SubjectSoulGenerationLayerKindV1::RelationshipPortfolio => {
            decode::<RelationshipPortfolio>(document)
        }
        SubjectSoulGenerationLayerKindV1::RelationshipTopology => {
            decode::<RelationshipTopology>(document)
        }
        SubjectSoulGenerationLayerKindV1::AutonomyReview => {
            super::autonomy_review::Review::decode(&document.body).map(|_| ())
        }
        SubjectSoulGenerationLayerKindV1::AutonomyStrategy => decode::<AutonomyStrategy>(document),
        SubjectSoulGenerationLayerKindV1::InnerLife => decode::<InnerLife>(document),
        SubjectSoulGenerationLayerKindV1::FeltSignificance => decode::<FeltSignificance>(document),
        SubjectSoulGenerationLayerKindV1::TemperamentContinuity => {
            decode::<TemperamentContinuity>(document)
        }
        SubjectSoulGenerationLayerKindV1::InnerConflict => decode::<InnerConflict>(document),
        SubjectSoulGenerationLayerKindV1::MentalPrivacy => decode::<MentalPrivacyState>(document),
        SubjectSoulGenerationLayerKindV1::PrivateDocument => {
            decode::<PrivateDocWorkspace>(document)
        }
        SubjectSoulGenerationLayerKindV1::PrivateGarden => decode::<PrivateGardenDoc>(document),
        SubjectSoulGenerationLayerKindV1::OuterVoice => decode::<OuterVoice>(document),
        SubjectSoulGenerationLayerKindV1::ConstitutionalRoot => {
            decode::<bm_core::memory::SoulConstitutionalRootV1>(document)
        }
        SubjectSoulGenerationLayerKindV1::SubjectInward => {
            decode::<bm_core::memory::SubjectInwardRecordV1>(document)
        }
        SubjectSoulGenerationLayerKindV1::RelationshipOverlay => {
            decode::<bm_core::memory::SubjectRelationshipOverlayV1>(document)
        }
    }
}

pub(super) struct PlanningSubjectSoulGenerationStores {
    pub(super) base: VerifiedSubjectSoulProjectionStores,
    pub(super) changes:
        Mutex<BTreeMap<(SubjectSoulGenerationLayerKindV1, String), Option<serde_json::Value>>>,
}

impl PlanningSubjectSoulGenerationStores {
    pub(super) fn new(base: VerifiedSubjectSoulProjectionStores) -> Self {
        Self {
            base,
            changes: Mutex::new(BTreeMap::new()),
        }
    }

    pub(super) fn get_typed<T: DeserializeOwned>(
        &self,
        layer: SubjectSoulGenerationLayerKindV1,
        key: &str,
    ) -> Result<Option<T>> {
        if let Some(value) = self
            .changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&(layer, key.to_string()))
            .cloned()
        {
            return value
                .map(|value| {
                    serde_json::from_value(value).map_err(|error| {
                        Error::config(
                            "subject_soul_generation_layer_plan",
                            format!("planning layer body is invalid: {error}"),
                        )
                    })
                })
                .transpose();
        }
        self.base.get_typed(layer.canonical_namespace(), key)
    }

    pub(super) fn set_typed<T: Serialize>(
        &self,
        layer: SubjectSoulGenerationLayerKindV1,
        key: &str,
        value: &T,
    ) -> Result<()> {
        let value = serde_json::to_value(value).map_err(|error| {
            Error::config(
                "subject_soul_generation_layer_plan",
                format!("planning layer body is not serializable: {error}"),
            )
        })?;
        self.changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert((layer, key.to_string()), Some(value));
        Ok(())
    }

    pub(super) fn clear_typed(
        &self,
        layer: SubjectSoulGenerationLayerKindV1,
        key: &str,
    ) -> Result<()> {
        self.changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert((layer, key.to_string()), None);
        Ok(())
    }

    pub(super) fn into_layer_mutations(
        self,
        owner: &SubjectSoulOwnerV1,
        generation: u64,
        revision: Option<u64>,
        current_persona_transcript: Option<&TranscriptTurnRecord>,
    ) -> Result<Vec<SubjectSoulGenerationLayerMutationV1>> {
        let input_sources = self.base.persona.read_sources()?;
        let changes = self
            .changes
            .into_inner()
            .map_err(|_| Error::config("subject_soul_generation_layer_plan", "lock poisoned"))?;
        let mut mutations = Vec::with_capacity(changes.len());
        for ((layer, key), value) in changes {
            let namespace = layer.canonical_namespace().to_string();
            let address = SubjectSoulManifestAddressV1 {
                namespace: namespace.clone(),
                physical_key: crate::runtime::soul_store::keys::soul_layer_key(
                    owner, &namespace, &key,
                )?,
            };
            let prior = self
                .base
                .documents
                .get(&(namespace, address.physical_key.clone()));
            match value {
                Some(body) => {
                    let document = SubjectSoulOwnedDocumentV1::new(
                        owner, generation, revision, &address, &body,
                    )
                    .map_err(|error| {
                        Error::config("subject_soul_generation_layer_plan", error.to_string())
                    })?;
                    let sources = if layer == SubjectSoulGenerationLayerKindV1::TurnPersonaEvidence
                    {
                        let evidence: bm_core::memory::GovernedTurnPersonaEvidenceV1 =
                            serde_json::from_value(body.clone()).map_err(|_| {
                                Error::config(
                                    "post_turn.persona_evidence",
                                    "invalid pending observation",
                                )
                            })?;
                        if let Some(record) = current_persona_transcript {
                            if record.key.memory_space_id != evidence.source.memory_space_id
                                || record.subject != evidence.source.mounted_subject_id
                                || record.key.channel_id != evidence.source.channel_id
                                || record.key.conversation_id != evidence.source.conversation_id
                                || record.turn_id != evidence.source.turn_id
                            {
                                return Err(Error::config(
                                    "post_turn.persona_evidence",
                                    "persona evidence differs from its exact current Transcript",
                                ));
                            }
                            bm_core::memory::SubjectSoulSourceRefV1::closure_from_transcript(record)
                                .map_err(|error| {
                                    Error::config("post_turn.persona_evidence", error.to_string())
                                })?
                        } else if evidence.visual_observations.is_empty() {
                            vec![bm_core::memory::SubjectSoulSourceRefV1::Transcript(
                                bm_core::memory::SubjectSoulTranscriptSourceRefV1 {
                                    memory_space_id: evidence.source.memory_space_id,
                                    subject_id: evidence.source.mounted_subject_id,
                                    channel_id: evidence.source.channel_id,
                                    conversation_id: evidence.source.conversation_id,
                                    turn_id: evidence.source.turn_id,
                                    sequence: evidence.source_sequence,
                                    canonical_turn_digest: evidence.canonical_turn_digest,
                                    transcript_content_digest: evidence.source_transcript_digest,
                                },
                            )]
                        } else {
                            return Err(Error::config(
                                "post_turn.persona_evidence",
                                "visual persona evidence requires its exact current Transcript",
                            ));
                        }
                    } else {
                        bm_core::memory::merge_subject_soul_source_lineage_v1(
                            owner,
                            [
                                prior
                                    .map_or(&[][..], |document| document.source_lineage.as_slice()),
                                input_sources.as_slice(),
                            ],
                        )
                        .map_err(|error| {
                            Error::config("post_turn.persona_evidence", error.to_string())
                        })?
                    };
                    let document = document.with_source_lineage(sources).map_err(|error| {
                        Error::config("post_turn.persona_evidence", error.to_string())
                    })?;
                    validate_subject_soul_generation_layer_document_body(layer, &document)?;
                    if prior.is_some_and(|prior| prior.content_digest == document.content_digest) {
                        continue;
                    }
                    mutations.push(SubjectSoulGenerationLayerMutationV1::Upsert {
                        layer,
                        expected_previous_digest: prior.map(|prior| prior.content_digest.clone()),
                        document: Box::new(document),
                    });
                }
                None => {
                    let Some(prior) = prior else {
                        continue;
                    };
                    mutations.push(SubjectSoulGenerationLayerMutationV1::Delete {
                        layer,
                        address,
                        expected_content_digest: prior.content_digest.clone(),
                    });
                }
            }
        }
        Ok(mutations)
    }

    pub(super) fn apply_self_runtime_effects(
        &self,
        effects: &[SelfRuntimePlannedEffectV1],
        relationship_scope_id: &str,
    ) -> Result<()> {
        for effect in effects {
            if self_runtime_subject_owned_soul_scope_id(effect)
                .is_some_and(|scope_id| scope_id != self.base.mounted_subject_id)
            {
                return Err(Error::config(
                    "subject_soul_autonomous_cycle",
                    "planned subject-owned Soul effect escaped the mounted subject",
                ));
            }
            if self_runtime_relationship_owned_soul_scope_id(effect)
                .is_some_and(|scope_id| scope_id != relationship_scope_id)
            {
                return Err(Error::config(
                    "subject_soul_autonomous_cycle",
                    "planned relationship-owned Soul effect escaped the active relationship",
                ));
            }
            match effect {
                SelfRuntimePlannedEffectV1::SetAutonomyStrategy { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearAutonomyStrategy { scope_id } => {
                    <Self as ScopedRecordStore<AutonomyStrategy>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::SetInnerLife { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearInnerLife { scope_id } => {
                    <Self as ScopedRecordStore<InnerLife>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::SetSelfModel { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearSelfModel { scope_id } => {
                    <Self as ScopedRecordStore<SelfModel>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::SetSelfContinuity { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearSelfContinuity { scope_id } => {
                    <Self as ScopedRecordStore<SelfContinuity>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::SetFeltSignificance { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearFeltSignificance { scope_id } => {
                    <Self as ScopedRecordStore<FeltSignificance>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::SetTemperamentContinuity { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearTemperamentContinuity { scope_id } => {
                    <Self as ScopedRecordStore<TemperamentContinuity>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::SetInnerConflict { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearInnerConflict { scope_id } => {
                    <Self as ScopedRecordStore<InnerConflict>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::SetPrivateDoc { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearPrivateDoc { scope_id } => {
                    <Self as ScopedRecordStore<PrivateDocWorkspace>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::SetMentalPrivacy { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearMentalPrivacy { scope_id } => {
                    <Self as ScopedRecordStore<MentalPrivacyState>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::SetOuterVoice { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearOuterVoice { scope_id } => {
                    <Self as ScopedRecordStore<OuterVoice>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::SetRelationshipTopology { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearRelationshipTopology { scope_id } => {
                    <Self as ScopedRecordStore<RelationshipTopology>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::SetRelationshipPortfolio { scope_id, value } => {
                    ScopedRecordStore::set(self, scope_id, value)?;
                }
                SelfRuntimePlannedEffectV1::ClearRelationshipPortfolio { scope_id } => {
                    <Self as ScopedRecordStore<RelationshipPortfolio>>::clear(self, scope_id)?;
                }
                SelfRuntimePlannedEffectV1::UpsertPrivateGardenDoc {
                    subject_id,
                    document,
                } => {
                    if subject_id != &self.base.mounted_subject_id {
                        return Err(Error::config(
                            "subject_soul_autonomous_cycle",
                            "private-garden effect escaped the mounted Soul owner",
                        ));
                    }
                    PrivateGardenStore::write(
                        self,
                        subject_id,
                        &document.path,
                        &document.content,
                        document.updated_at,
                    )?;
                }
                SelfRuntimePlannedEffectV1::DeletePrivateGardenDoc {
                    subject_id,
                    doc_path,
                } => {
                    if subject_id != &self.base.mounted_subject_id {
                        return Err(Error::config(
                            "subject_soul_autonomous_cycle",
                            "private-garden delete escaped the mounted Soul owner",
                        ));
                    }
                    PrivateGardenStore::delete(self, subject_id, doc_path)?;
                }
                SelfRuntimePlannedEffectV1::SetWorldSense { .. }
                | SelfRuntimePlannedEffectV1::ClearWorldSense { .. }
                | SelfRuntimePlannedEffectV1::ApplyContinuityCapsules { .. }
                | SelfRuntimePlannedEffectV1::UpsertTaskLearning { .. }
                | SelfRuntimePlannedEffectV1::PutTaskArtifact { .. }
                | SelfRuntimePlannedEffectV1::DeleteTaskArtifact { .. }
                | SelfRuntimePlannedEffectV1::WriteRuntimeSkill { .. }
                | SelfRuntimePlannedEffectV1::RemoveRuntimeSkill { .. }
                | SelfRuntimePlannedEffectV1::SetLegacyMemory { .. }
                | SelfRuntimePlannedEffectV1::WriteDailyNote { .. } => {}
            }
        }
        Ok(())
    }
}

pub(super) fn self_runtime_subject_soul_scope_id(
    effect: &SelfRuntimePlannedEffectV1,
) -> Option<&str> {
    self_runtime_subject_owned_soul_scope_id(effect)
        .or_else(|| self_runtime_relationship_owned_soul_scope_id(effect))
}

pub(super) fn self_runtime_subject_owned_soul_scope_id(
    effect: &SelfRuntimePlannedEffectV1,
) -> Option<&str> {
    match effect {
        SelfRuntimePlannedEffectV1::SetAutonomyStrategy { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearAutonomyStrategy { scope_id }
        | SelfRuntimePlannedEffectV1::SetInnerLife { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearInnerLife { scope_id }
        | SelfRuntimePlannedEffectV1::SetSelfModel { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearSelfModel { scope_id }
        | SelfRuntimePlannedEffectV1::SetSelfContinuity { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearSelfContinuity { scope_id }
        | SelfRuntimePlannedEffectV1::SetFeltSignificance { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearFeltSignificance { scope_id }
        | SelfRuntimePlannedEffectV1::SetTemperamentContinuity { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearTemperamentContinuity { scope_id }
        | SelfRuntimePlannedEffectV1::SetInnerConflict { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearInnerConflict { scope_id }
        | SelfRuntimePlannedEffectV1::SetPrivateDoc { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearPrivateDoc { scope_id }
        | SelfRuntimePlannedEffectV1::SetRelationshipTopology { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearRelationshipTopology { scope_id }
        | SelfRuntimePlannedEffectV1::SetRelationshipPortfolio { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearRelationshipPortfolio { scope_id } => Some(scope_id),
        _ => None,
    }
}

pub(super) fn self_runtime_relationship_owned_soul_scope_id(
    effect: &SelfRuntimePlannedEffectV1,
) -> Option<&str> {
    match effect {
        SelfRuntimePlannedEffectV1::SetMentalPrivacy { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearMentalPrivacy { scope_id }
        | SelfRuntimePlannedEffectV1::SetOuterVoice { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearOuterVoice { scope_id } => Some(scope_id),
        _ => None,
    }
}

pub(super) fn self_runtime_relationship_scope_id(
    scoped_runtime: &SubjectScopedRuntime,
    channel: &str,
    chat_id: &str,
) -> String {
    scoped_runtime
        .relationship_scope
        .as_ref()
        .map(|scope| scope.relationship_id.clone())
        .unwrap_or_else(|| {
            bm_core::memory::relationship_scope_id(
                &scoped_runtime.mounted_subject_id,
                channel,
                chat_id,
            )
        })
}

pub(super) fn self_runtime_initial_effects_from_private_garden_mutations(
    base: &SubjectSoulAutonomousPlanningBase,
    mutations: &[SubjectSoulGenerationLayerMutationV1],
) -> Result<Vec<SelfRuntimePlannedEffectV1>> {
    let mounted_subject_id = &base.owner.subject_id;
    mutations
        .iter()
        .map(|mutation| match mutation {
            SubjectSoulGenerationLayerMutationV1::Upsert {
                layer: SubjectSoulGenerationLayerKindV1::PrivateGarden,
                document,
                ..
            } => Ok(SelfRuntimePlannedEffectV1::UpsertPrivateGardenDoc {
                subject_id: mounted_subject_id.to_string(),
                document: serde_json::from_value(document.body.clone()).map_err(|error| {
                    Error::config("subject_soul_autonomous_cycle", error.to_string())
                })?,
            }),
            SubjectSoulGenerationLayerMutationV1::Delete {
                layer: SubjectSoulGenerationLayerKindV1::PrivateGarden,
                address,
                ..
            } => Ok(SelfRuntimePlannedEffectV1::DeletePrivateGardenDoc {
                subject_id: mounted_subject_id.to_string(),
                doc_path: base
                    .verified
                    .closure_documents
                    .iter()
                    .find(|((ns, key), _)| ns == &address.namespace && key == &address.physical_key)
                    .and_then(|(_, value)| value.get("body")?.get("path")?.as_str())
                    .ok_or_else(|| {
                        Error::config_code(
                            "subject_soul_autonomous_cycle",
                            "missing_verified_garden_path",
                        )
                    })?
                    .to_owned(),
            }),
            _ => Err(Error::config(
                "subject_soul_autonomous_cycle",
                "specialized private-garden planner emitted a non-private effect",
            )),
        })
        .collect()
}

/// Marker restricted strictly to the 12 isomorphic Subject Soul generation layers.
/// `SelfAuthoredCore` and `CoreRevisionLedger` deliberately do NOT implement this trait
/// so their explicit `ScopedRecordStore` impls remain coherence-disjoint (zero E0119).
pub(crate) trait KeyedGenerationLayerRecord:
    serde::Serialize + serde::de::DeserializeOwned
{
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1;
}

impl KeyedGenerationLayerRecord for SelfModel {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::SelfModel;
}
impl KeyedGenerationLayerRecord for SelfContinuity {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::SelfContinuity;
}
impl KeyedGenerationLayerRecord for RelationshipPortfolio {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::RelationshipPortfolio;
}
impl KeyedGenerationLayerRecord for RelationshipTopology {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::RelationshipTopology;
}
impl KeyedGenerationLayerRecord for AutonomyStrategy {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::AutonomyStrategy;
}
impl KeyedGenerationLayerRecord for OuterVoice {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::OuterVoice;
}
impl KeyedGenerationLayerRecord for InnerLife {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::InnerLife;
}
impl KeyedGenerationLayerRecord for FeltSignificance {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::FeltSignificance;
}
impl KeyedGenerationLayerRecord for TemperamentContinuity {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::TemperamentContinuity;
}
impl KeyedGenerationLayerRecord for InnerConflict {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::InnerConflict;
}
impl KeyedGenerationLayerRecord for MentalPrivacyState {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::MentalPrivacy;
}
impl KeyedGenerationLayerRecord for PrivateDocWorkspace {
    const LAYER_KIND: SubjectSoulGenerationLayerKindV1 =
        SubjectSoulGenerationLayerKindV1::PrivateDocument;
}

impl<T: KeyedGenerationLayerRecord> ScopedRecordStore<T> for PlanningSubjectSoulGenerationStores {
    fn get(&self, key: &str) -> Result<Option<T>> {
        self.get_typed(T::LAYER_KIND, key)
    }

    fn set(&self, key: &str, value: &T) -> Result<()> {
        self.set_typed(T::LAYER_KIND, key, value)
    }

    fn clear(&self, key: &str) -> Result<()> {
        self.clear_typed(T::LAYER_KIND, key)
    }
}

impl ScopedRecordStore<SelfAuthoredCore> for PlanningSubjectSoulGenerationStores {
    fn get(&self, scope_id: &str) -> Result<Option<SelfAuthoredCore>> {
        <VerifiedSubjectSoulProjectionStores as ScopedRecordStore<SelfAuthoredCore>>::get(
            &self.base, scope_id,
        )
    }

    fn set(&self, _scope_id: &str, _core: &SelfAuthoredCore) -> Result<()> {
        Err(Error::config(
            "subject_soul_autonomous_cycle",
            "Self-Authored Core must be committed by the canonical revision planner",
        ))
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        Err(Error::config(
            "subject_soul_autonomous_cycle",
            "Self-Authored Core cannot be cleared by a generation-layer overlay",
        ))
    }
}

impl ScopedRecordStore<CoreRevisionLedger> for PlanningSubjectSoulGenerationStores {
    fn get(&self, scope_id: &str) -> Result<Option<CoreRevisionLedger>> {
        <VerifiedSubjectSoulProjectionStores as ScopedRecordStore<CoreRevisionLedger>>::get(
            &self.base, scope_id,
        )
    }

    fn set(&self, _scope_id: &str, _ledger: &CoreRevisionLedger) -> Result<()> {
        Err(Error::config(
            "subject_soul_autonomous_cycle",
            "Core revision ledger must be committed by the canonical revision planner",
        ))
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        Err(Error::config(
            "subject_soul_autonomous_cycle",
            "Core revision ledger cannot be cleared by a generation-layer overlay",
        ))
    }
}

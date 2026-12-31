#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    pub(super) fn write_candidates_transactional(
        &self,
        candidates: Vec<MemoryWriteCandidate>,
        lifecycle: RuntimeLifecycleReport,
        now_secs: u64,
        mutation_operation: Option<MemoryMutationExecutionContext>,
    ) -> Result<MemoryWriteReport> {
        let operation = "write.candidates";
        let semantic_governance = govern_write_candidates(&candidates);
        let semantically_accepted_candidate_ids = semantic_governance
            .accepted_candidate_ids
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let accepted_candidates = candidates
            .iter()
            .filter(|candidate| {
                semantically_accepted_candidate_ids.contains(candidate.candidate_id.as_str())
            })
            .collect::<Vec<_>>();
        let accepted_draft_pairs = accepted_candidates
            .iter()
            .filter_map(|candidate| {
                let target = candidate.governed_target().unwrap_or(&candidate.target);
                candidate
                    .to_long_term_draft_for_target(target, &self.config.scope.chat_id, now_secs)
                    .map(|draft| (*candidate, draft))
            })
            .collect::<Vec<_>>();
        for (_, draft) in &accepted_draft_pairs {
            self.validate_draft_partition(&draft.subject_visibility)?;
        }
        let policy_filter =
            self.filter_long_term_draft_pairs_by_policy(accepted_draft_pairs, now_secs)?;
        let accepted_draft_pairs = policy_filter.kept;
        let suppressed_long_term_policy_ids = policy_filter.policy_ids;
        let suppressed_draft_count = policy_filter.blocked_count;
        let accepted_drafts = accepted_draft_pairs
            .iter()
            .map(|(_, draft)| draft.clone())
            .collect::<Vec<_>>();
        let mut mutations = Vec::new();
        let mut preconditions = Vec::new();
        let shared_fact_governance = if accepted_drafts.is_empty() {
            None
        } else {
            let store = self.governed_fact_view();
            let planning_store = PlanningLongTermMemoryStore::new(
                &store,
                &self.config.scoped_runtime.actor_subject_id,
                self.long_term_sources(None),
            )?;
            let mut context = SharedFactWriteGovernanceContext::new(
                self.config.memory_space_id.clone(),
                self.config.scoped_runtime.mounted_subject_id.clone(),
                self.config.scoped_runtime.actor_subject_id.clone(),
                SharedMemoryWriteSource::ManualTool,
            );
            context.relationship_id = self
                .config
                .scoped_runtime
                .relationship_scope
                .as_ref()
                .map(|scope| scope.relationship_id.clone());
            let plan = plan_governed_shared_memory_in_space(
                &planning_store,
                &accepted_drafts,
                now_secs,
                context,
            )?;
            self.reject_reported_subject_visibility_transition(&plan.outcome)?;
            planning_store.stage_governed_evidence_refs(&plan.accepted_drafts)?;
            planning_store.stage_entries(&plan.accepted_entries)?;
            let owner_plan = planning_store.into_plan(
                &self.config.memory_space_id,
                &self.config.memory_space_id,
                &self.config.store_platform,
                self.runtime_budget()
                    .governed_state_budget
                    .max_retained_long_term_revisions_per_owner,
            )?;
            let facet_plan = self.plan_long_term_facet_index_mutations_for_store_mutations(
                &owner_plan.mutations,
                &owner_plan.preconditions,
            )?;
            mutations.extend(owner_plan.mutations);
            merge_all_preconditions(&mut preconditions, owner_plan.preconditions)?;
            mutations.extend(facet_plan.mutations);
            merge_all_preconditions(&mut preconditions, facet_plan.preconditions)?;
            Some(plan.outcome)
        };
        let long_term_changed = shared_fact_governance
            .as_ref()
            .map(|outcome| outcome.changed)
            .unwrap_or(0);
        mutations.extend(plan_soul_handoff_derived_memory_ref_mutations(
            &self.config.subject_id,
            &candidates,
            now_secs,
        )?);

        let changed = long_term_changed;
        let changed_count = changed.to_string();
        let commit = MemoryWriteTransactionCommit {
            lifecycle,
            operation,
            lifecycle_kind: RuntimeLifecycleEventKind::RuntimeLifecycle,
            lifecycle_effect: RuntimeLifecycleEffect::RunMaintenance,
            changed: changed > 0,
            summary: operation.to_string(),
            extra_payload: &[("changed_count", changed_count)],
            plan: MemoryStoreMutationPlan {
                mutations,
                preconditions,
            },
            changed_count: changed,
        };
        let (lifecycle_report, transaction) =
            self.commit_memory_write_transaction_with_operation(commit, mutation_operation)?;
        let shared_fact_accepted = shared_fact_governance
            .as_ref()
            .map(|outcome| outcome.accepted)
            .unwrap_or(0);
        let shared_fact_rejected = shared_fact_governance
            .as_ref()
            .map(|outcome| outcome.rejected)
            .unwrap_or(0);
        let final_accepted_count = shared_fact_accepted;
        let policy_reason = if suppressed_draft_count > 0 {
            format!(
                ", suppressed_by_long_term_policy={}, policy_ids={}",
                suppressed_draft_count,
                suppressed_long_term_policy_ids.join("|")
            )
        } else {
            String::new()
        };

        Ok(MemoryWriteReport {
            accepted: semantic_governance.proposal_count > 0
                && semantic_governance.rejected_count == 0
                && semantic_governance.deferred_count == 0
                && shared_fact_rejected == 0
                && suppressed_draft_count == 0
                && final_accepted_count == semantic_governance.proposal_count,
            changed,
            operation,
            reason: format!(
                "submitted={}, semantic_accepted={}, semantic_rejected={}, semantic_deferred={}, final_accepted={}, shared_fact_accepted={}, shared_fact_rejected={}{}",
                semantic_governance.proposal_count,
                semantic_governance.accepted_count,
                semantic_governance.rejected_count,
                semantic_governance.deferred_count,
                final_accepted_count,
                shared_fact_accepted,
                shared_fact_rejected,
                policy_reason
            ),
            lifecycle_report,
            transaction: Some(transaction),
            semantic_governance: Some(semantic_governance),
            shared_fact_governance,
            evidence_documents: None,
        })
    }

    pub(super) fn evaluate_long_term_governed_evidence_gate(
        &self,
        read_view: &RecallReadView,
        evidence_refs: &[bm_core::memory::GovernedOwnerRevisionRef],
        effective_time: u64,
    ) -> Result<GovernedRequiredPremiseGate> {
        use bm_core::memory::{PremiseEvaluationDecision, MAX_GOVERNED_PREMISE_DECISION_REF_BYTES};
        if evidence_refs.is_empty() {
            return Ok(GovernedRequiredPremiseGate::NotApplicable);
        }
        let bounded_ref = |prefix: &str, id: &str| {
            let max_id = MAX_GOVERNED_PREMISE_DECISION_REF_BYTES
                .saturating_sub(prefix.len())
                .saturating_sub(1);
            let mut end = max_id.min(id.len());
            while end > 0 && !id.is_char_boundary(end) {
                end -= 1;
            }
            let suffix = id[..end].trim();
            if suffix.is_empty() {
                prefix.to_string()
            } else {
                format!("{prefix}:{suffix}")
            }
        };
        let scope_ids = self.governed_evidence_facet_scope_ids();
        let max_entries = crate::storage::config::StoreCapacityBudget::from_runtime_budget(
            self.runtime_budget().store_budget,
        )
        .kv_max_entries;
        let mounted_subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let mut bindings_by_key = BTreeMap::new();
        for subject_id in scope_ids {
            let manifest_key = governed_evidence_source_claim_manifest_key(
                &self.config.memory_space_id,
                &subject_id,
            )?;
            let Some(raw_manifest) = read_view.json_value(
                crate::runtime::recall_store::evidence_manifest::GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
                &manifest_key,
            ) else {
                continue;
            };
            let Ok(manifest) = bm_core::compact_runtime::json::from_value::<
                GovernedEvidenceSourceClaimManifest,
            >(raw_manifest.clone()) else {
                return Ok(GovernedRequiredPremiseGate::Blocked {
                    decision_ref: "evidence_corrupt:manifest".to_string(),
                    decision: PremiseEvaluationDecision::Unsatisfied,
                });
            };
            if manifest.mounted_subject_id != subject_id
                || manifest
                    .validate_exact(
                        &self.config.memory_space_id,
                        &subject_id,
                        manifest.owner_claim_bindings.clone(),
                        max_entries,
                    )
                    .is_err()
            {
                return Ok(GovernedRequiredPremiseGate::Blocked {
                    decision_ref: "evidence_invalid:manifest".to_string(),
                    decision: PremiseEvaluationDecision::Unsatisfied,
                });
            }
            for binding in manifest.owner_claim_bindings {
                bindings_by_key.insert(
                    binding.owner_physical_key.clone(),
                    (subject_id.clone(), binding),
                );
            }
        }
        for ev_ref in evidence_refs {
            if !ev_ref.is_valid()
                || ev_ref.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
            {
                return Ok(GovernedRequiredPremiseGate::Blocked {
                    decision_ref: bounded_ref("evidence_invalid_ref", &ev_ref.owner_ref.owner_id),
                    decision: PremiseEvaluationDecision::Unsatisfied,
                });
            }
            let key = scoped_governed_evidence_document_key(
                &self.config.memory_space_id,
                &ev_ref.owner_ref.owner_id,
            )?;
            let Some((subject_id, binding)) = bindings_by_key.get(&key) else {
                return Ok(GovernedRequiredPremiseGate::Blocked {
                    decision_ref: bounded_ref("evidence_missing", &ev_ref.owner_ref.owner_id),
                    decision: PremiseEvaluationDecision::Unsatisfied,
                });
            };
            if binding.document_id != ev_ref.owner_ref.owner_id {
                return Ok(GovernedRequiredPremiseGate::Blocked {
                    decision_ref: bounded_ref("evidence_invalid", &ev_ref.owner_ref.owner_id),
                    decision: PremiseEvaluationDecision::Unsatisfied,
                });
            }
            if !bm_core::memory::evidence_document_visible_to_subject(
                binding.scope,
                binding.privacy,
                subject_id,
                binding.owner_incarnation,
                mounted_subject_id,
                self.config
                    .subject_registry
                    .active_ref(mounted_subject_id)?
                    .incarnation,
            ) {
                return Ok(GovernedRequiredPremiseGate::Blocked {
                    decision_ref: bounded_ref("evidence_private", &ev_ref.owner_ref.owner_id),
                    decision: PremiseEvaluationDecision::PrivacyBlocked,
                });
            }
            if binding.owner_revision != ev_ref.owner_revision {
                return Ok(GovernedRequiredPremiseGate::Blocked {
                    decision_ref: bounded_ref("evidence_stale_rev", &ev_ref.owner_ref.owner_id),
                    decision: PremiseEvaluationDecision::Unsatisfied,
                });
            }
            let valid_at = binding.valid_from.is_none_or(|from| effective_time >= from)
                && binding
                    .valid_until
                    .is_none_or(|until| effective_time < until);
            if !valid_at {
                return Ok(GovernedRequiredPremiseGate::Blocked {
                    decision_ref: bounded_ref("evidence_expired", &ev_ref.owner_ref.owner_id),
                    decision: PremiseEvaluationDecision::Expired,
                });
            }
        }
        Ok(GovernedRequiredPremiseGate::Satisfied {
            decision_ref: format!("evidence_verified:{}", evidence_refs.len()),
        })
    }

    pub(super) fn memory_write_transaction_scope(&self) -> StoreEventScope {
        let conversation_id = self
            .last_conversation_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .or_else(|| self.config.scope.conversation_id.clone())
            .unwrap_or_else(|| self.config.scope.chat_id.clone());
        StoreEventScope::new(
            self.config.identity.agent_id.clone(),
            self.config.identity.owner_id.clone(),
            self.config.scope.channel.clone(),
            self.config.scope.chat_id.clone(),
        )
        .with_memory_space(self.config.memory_space_id.clone())
        .with_subject(self.config.scoped_runtime.mounted_subject_id.clone())
        .with_conversation(conversation_id)
    }

    pub(super) fn runtime_skill_transaction_scope(
        &self,
        owning_scope: &RuntimeSkillOwningScope,
    ) -> Result<StoreEventScope> {
        let scope = self.memory_write_transaction_scope();
        match owning_scope {
            RuntimeSkillOwningScope::Subject { mounted_subject_id } => {
                if mounted_subject_id != &self.config.scoped_runtime.mounted_subject_id {
                    return Err(Error::config(
                        "runtime_skill_owner_plan",
                        "subject RuntimeSkill owning scope must equal the runtime mounted subject",
                    ));
                }
                Ok(scope.with_subject(mounted_subject_id.clone()))
            }
            RuntimeSkillOwningScope::SharedProgram => Ok(scope.with_shared_program()),
        }
    }

    pub(super) fn active_system_governor_subject_id(&self) -> Option<&str> {
        self.config
            .subject_registry
            .system_governor()
            .filter(|subject| subject.lifecycle_state == SubjectLifecycleState::Active)
            .map(|subject| subject.subject_id.as_str())
    }

    pub(super) fn governed_evidence_facet_scope_ids(&self) -> Vec<String> {
        let mounted = self.config.scoped_runtime.mounted_subject_id.trim();
        let mut scopes = Vec::with_capacity(2);
        if !mounted.is_empty() {
            scopes.push(mounted.to_string());
        }
        if let Some(governor_id) = self.active_system_governor_subject_id() {
            let governor_id = governor_id.trim();
            if !governor_id.is_empty() && !scopes.iter().any(|existing| existing == governor_id) {
                scopes.push(governor_id.to_string());
            }
        }
        scopes
    }

    pub(super) fn governed_long_term_facet_index_subject_ids(&self) -> Vec<String> {
        vec![self.config.memory_space_id.clone()]
    }

    pub(super) fn governed_facet_owner_scope_id<'a>(
        &'a self,
        owner_ref: &GovernedMemoryOwnerRef,
    ) -> &'a str {
        if owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm {
            self.config.memory_space_id.as_str()
        } else {
            self.config.scoped_runtime.mounted_subject_id.as_str()
        }
    }

    pub(super) fn filter_projection_visible_long_term_entries(
        &self,
        entries: Vec<LongTermMemoryEntry>,
        facet_store: Option<&StorePlatform>,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        let mut governed_ids = Vec::new();
        let mut visible_owner_refs = BTreeSet::new();
        for entry in &entries {
            if !entry.privacy.projection_content_allowed()
                || self.fact_visibility(
                    &entry.subject_visibility,
                    entry.source_scope,
                    entry.source_chat_id.as_deref(),
                )? != MemorySubjectVisibilityDecision::Allowed
            {
                continue;
            }
            let owner_ref =
                GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, entry.id.clone());
            governed_ids.push(
                scoped_memory_facet_owner_storage_key(
                    &self.config.memory_space_id,
                    &self.config.memory_space_id,
                    &owner_ref,
                )
                .map_err(|error| Error::config("memory_facet_index_read", error.to_string()))?,
            );
            visible_owner_refs.insert(owner_ref);
        }
        let facet_docs = if governed_ids.is_empty() {
            BTreeMap::new()
        } else {
            let Some(store) = facet_store else {
                return Ok(Vec::new());
            };
            store
                .read_json_docs_by_keys(MEMORY_FACET_INDEX_NAMESPACE, &governed_ids)?
                .into_iter()
                .filter_map(|(_, value)| {
                    serde_json::from_value::<MemoryFacetIndexDoc>(value)
                        .ok()
                        .map(|facet| (facet.owner_ref.clone(), facet))
                })
                .collect::<BTreeMap<_, _>>()
        };
        Ok(entries
            .into_iter()
            .filter(|entry| {
                let owner_ref = GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::LongTerm,
                    entry.id.clone(),
                );
                visible_owner_refs.contains(&owner_ref)
                    && facet_docs.get(&owner_ref).is_some_and(|facet| {
                        self.long_term_entry_matches_governed_facet(entry, facet)
                    })
            })
            .collect())
    }

    pub(super) fn materialized_visible_long_term_entries(
        &self,
        read_view: &RecallReadView,
        owner_states: &BTreeMap<GovernedMemoryOwnerRef, MaterializedLongTermRecallState>,
        temporal_operation: crate::MemoryRecallTemporalOperation,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        let mut visible = Vec::new();
        for (owner_ref, state) in owner_states {
            let expected_eligibility = match temporal_operation {
                crate::MemoryRecallTemporalOperation::Current => {
                    GovernedRecallEligibility::EligibleCurrent
                }
                crate::MemoryRecallTemporalOperation::HistoricalAsOf { .. } => {
                    GovernedRecallEligibility::EligibleHistoricalAsOf
                }
            };
            let subject_visibility = self.material_visibility(&state.projection.material)?;
            if state.selected_decision.eligibility != expected_eligibility
                || owner_ref != &state.projection.material.owner_ref
                || !state
                    .projection
                    .material
                    .privacy_class
                    .projection_content_allowed()
                || subject_visibility != MemorySubjectVisibilityDecision::Allowed
            {
                continue;
            }
            let entry = governed_indexes::project_long_term_evidence(
                read_view,
                &state.projection.material.to_current_projection()?,
                &[],
            )?;
            if matches!(
                temporal_operation,
                crate::MemoryRecallTemporalOperation::HistoricalAsOf { .. }
            ) {
                visible.push(entry);
                continue;
            }
            let key = scoped_memory_facet_owner_storage_key(
                &self.config.memory_space_id,
                &self.config.memory_space_id,
                owner_ref,
            )
            .map_err(|error| Error::config("memory_facet_index_read", error.to_string()))?;
            let Some(facet) =
                read_view.json::<MemoryFacetIndexDoc>(MEMORY_FACET_INDEX_NAMESPACE, &key)?
            else {
                continue;
            };
            if self.long_term_entry_matches_governed_facet(&entry, &facet) {
                visible.push(entry);
            }
        }
        Ok(visible)
    }

    pub(super) fn build_materialized_long_term_recall_states(
        &self,
        read_view: &RecallReadView,
        temporal_operation: crate::MemoryRecallTemporalOperation,
        runtime_budget: &RuntimeBudgetReport,
        operation_time: u64,
    ) -> Result<MaterializedLongTermRecallClosure> {
        let budget = runtime_budget.governed_state_budget;
        match temporal_operation {
            crate::MemoryRecallTemporalOperation::Current => {
                let projections = read_view.current_long_term_projections(
                    budget.max_retained_long_term_revisions_per_owner,
                )?;
                if projections.len() > budget.max_validity_joins {
                    return Err(Error::config(
                        "governed_current_recall",
                        "materialized long-term owners exceed the request-pinned validity join budget",
                    ));
                }
                let query_time = select_long_term_current_recall_query_time(
                    projections.values().map(Box::as_ref),
                    operation_time,
                )?;
                let temporal_query = GovernedRecallTemporalQuery::Current { query_time };
                let mut subject_visibility_denied_owner_refs = BTreeSet::new();
                let states = projections
                    .into_iter()
                    .filter_map(|(owner_ref, authority)| {
                        match self.material_visibility(&authority.projection().material) {
                            Ok(MemorySubjectVisibilityDecision::Allowed) => {
                                Some(Ok((owner_ref, authority)))
                            }
                            Ok(MemorySubjectVisibilityDecision::Denied) => {
                                self.audit(
                                    "memory_recall.subject_visibility",
                                    false,
                                    "subject_visibility_blocked",
                                );
                                subject_visibility_denied_owner_refs.insert(owner_ref);
                                None
                            }
                            Err(error) => {
                                self.audit(
                                    "memory_recall.subject_visibility",
                                    false,
                                    "subject_visibility_policy_invalid",
                                );
                                Some(Err(error))
                            }
                        }
                    })
                    .collect::<Result<Vec<_>>>()?
                    .into_iter()
                    .map(|(owner_ref, authority)| {
                        let lifecycle =
                            project_current_long_term_recall_lifecycle_facts(&authority)?;
                        let projection = authority.projection().clone();
                        let disclosure = if projection
                            .material
                            .privacy_class
                            .projection_content_allowed()
                        {
                            GovernedRecallDisclosure::Allowed
                        } else {
                            GovernedRecallDisclosure::PrivacyBlocked
                        };
                        let required_premise = self.evaluate_long_term_governed_evidence_gate(
                            read_view,
                            &projection.material.governed_evidence_refs,
                            query_time,
                        )?;
                        let dynamic_state_resolution =
                            build_current_dynamic_state_resolution_report(
                                &lifecycle,
                                query_time,
                                GovernedRecallAuthorityGates {
                                    disclosure,
                                    required_premise,
                                    profile_budget_drop: GovernedProfileBudgetDrop::None,
                                },
                            )?;
                        let selected_decision = dynamic_state_resolution.current_decision.clone();
                        Ok((
                            owner_ref,
                            MaterializedLongTermRecallState {
                                projection: Box::new(projection),
                                dynamic_state_resolution: Box::new(dynamic_state_resolution),
                                lineage_report: None,
                                selected_decision: Box::new(selected_decision),
                            },
                        ))
                    })
                    .collect::<Result<BTreeMap<_, _>>>()?;
                let eligibility_report = build_governed_recall_eligibility_report(
                    states
                        .values()
                        .map(|state| (*state.selected_decision).clone()),
                    temporal_query,
                    budget.max_validity_joins,
                )?;
                Ok(MaterializedLongTermRecallClosure {
                    owner_states: states,
                    subject_visibility_denied_owner_refs,
                    eligibility_report,
                })
            }
            crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time } => {
                let authorities = read_view.historical_long_term_authorities(
                    as_of_time,
                    budget.max_retained_long_term_revisions_per_owner,
                    budget.max_lineage_depth,
                    budget.max_as_of_candidates,
                )?;
                if authorities.len() > budget.max_validity_joins {
                    return Err(Error::config(
                        "governed_historical_recall",
                        "historical long-term owners exceed the request-pinned validity join budget",
                    ));
                }
                let query_time = select_long_term_historical_recall_query_time(
                    authorities.values().map(Box::as_ref),
                    operation_time,
                )?;
                if as_of_time > query_time {
                    return Err(Error::config(
                        "governed_historical_recall",
                        "historical as-of time cannot be later than the pinned logical query time",
                    ));
                }
                let temporal_query = GovernedRecallTemporalQuery::HistoricalAsOf {
                    query_time,
                    as_of_time,
                };
                let mut subject_visibility_denied_owner_refs = BTreeSet::new();
                let states = authorities
                    .into_iter()
                    .filter_map(|(owner_ref, authority)| {
                        let decision = authority
                            .lineage_materials()
                            .try_fold(
                                MemorySubjectVisibilityDecision::Allowed,
                                |prior, material| {
                                    if prior == MemorySubjectVisibilityDecision::Denied {
                                        return Ok(prior);
                                    }
                                    self.material_visibility(material)
                                },
                            )
                            .and_then(|prior| {
                                authority.purged_lineage_successors().iter().try_fold(
                                    prior,
                                    |prior, proof| {
                                        if prior == MemorySubjectVisibilityDecision::Denied {
                                            return Ok(prior);
                                        }
                                        if !proof.permits_chat(&self.config.scope.chat_id) {
                                            return Ok(MemorySubjectVisibilityDecision::Denied);
                                        }
                                        self.subject_visibility_decision_for_subject(
                                            proof.subject_visibility(),
                                            &self.config.scoped_runtime.mounted_subject_id,
                                        )
                                    },
                                )
                            });
                        match decision {
                            Ok(MemorySubjectVisibilityDecision::Allowed) => {
                                Some(Ok((owner_ref, authority)))
                            }
                            Ok(MemorySubjectVisibilityDecision::Denied) => {
                                self.audit(
                                    "memory_recall.subject_visibility",
                                    false,
                                    "subject_visibility_blocked",
                                );
                                subject_visibility_denied_owner_refs.insert(owner_ref);
                                None
                            }
                            Err(error) => {
                                self.audit(
                                    "memory_recall.subject_visibility",
                                    false,
                                    "subject_visibility_policy_invalid",
                                );
                                Some(Err(error))
                            }
                        }
                    })
                    .collect::<Result<Vec<_>>>()?
                    .into_iter()
                    .map(|(owner_ref, authority)| {
                        let lifecycle =
                            project_historical_long_term_recall_lifecycle_facts(&authority)?;
                        let projection = authority.projection().clone();
                        let lineage_report = authority.lineage_report().clone();
                        let disclosure = if projection
                            .material
                            .privacy_class
                            .projection_content_allowed()
                        {
                            GovernedRecallDisclosure::Allowed
                        } else {
                            GovernedRecallDisclosure::PrivacyBlocked
                        };
                        let required_premise = self.evaluate_long_term_governed_evidence_gate(
                            read_view,
                            &projection.material.governed_evidence_refs,
                            as_of_time,
                        )?;
                        let dynamic_state_resolution =
                            build_historical_dynamic_state_resolution_report(
                                &lifecycle,
                                query_time,
                                as_of_time,
                                GovernedRecallAuthorityGates {
                                    disclosure,
                                    required_premise,
                                    profile_budget_drop: GovernedProfileBudgetDrop::None,
                                },
                            )?;
                        let selected_decision = dynamic_state_resolution
                            .as_of_decision
                            .clone()
                            .ok_or_else(|| {
                                Error::config(
                                    "governed_historical_recall",
                                    "canonical historical report omitted its as-of decision",
                                )
                            })?;
                        Ok((
                            owner_ref,
                            MaterializedLongTermRecallState {
                                projection: Box::new(projection),
                                dynamic_state_resolution: Box::new(dynamic_state_resolution),
                                lineage_report: Some(Box::new(lineage_report)),
                                selected_decision: Box::new(selected_decision),
                            },
                        ))
                    })
                    .collect::<Result<BTreeMap<_, _>>>()?;
                enforce_historical_obsolete_decision_budget(
                    states
                        .values()
                        .map(|state| &state.dynamic_state_resolution.current_decision),
                    budget.max_obsolete_decisions,
                )?;
                let eligibility_report = build_governed_recall_eligibility_report(
                    states
                        .values()
                        .map(|state| (*state.selected_decision).clone()),
                    temporal_query,
                    budget.max_as_of_candidates,
                )?;
                Ok(MaterializedLongTermRecallClosure {
                    owner_states: states,
                    subject_visibility_denied_owner_refs,
                    eligibility_report,
                })
            }
        }
    }

    pub(super) fn long_term_entry_matches_governed_facet(
        &self,
        entry: &LongTermMemoryEntry,
        facet: &MemoryFacetIndexDoc,
    ) -> bool {
        let factual_owner_id = self.config.memory_space_id.trim();
        entry.privacy.projection_content_allowed()
            && facet.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm
            && facet.owner_ref.owner_id == entry.id
            && facet.schema_version == bm_core::memory::MEMORY_FACET_SCHEMA_VERSION
            && facet.status == MemoryFacetStatus::Active
            && facet.memory_space_id == self.config.memory_space_id
            && facet.privacy == entry.privacy
            && facet.owner_revision == entry.owner_revision
            && !factual_owner_id.is_empty()
            && facet
                .subject_ids
                .iter()
                .any(|subject_id| subject_id == factual_owner_id)
    }

    pub(super) fn evidence_document_visible_to_subject(
        &self,
        document: &GovernedEvidenceDocument,
        mounted_subject_id: &str,
    ) -> bool {
        validate_governed_evidence_document(document).is_ok()
            && document.memory_space_id == self.config.memory_space_id
            && self
                .config
                .subject_registry
                .active_ref(mounted_subject_id.trim())
                .is_ok_and(|viewer| {
                    bm_core::memory::evidence_document_visible_to_subject(
                        document.scope,
                        document.privacy,
                        &document.mounted_subject_id,
                        document.owner_incarnation,
                        &viewer.subject_id,
                        viewer.incarnation,
                    )
                })
    }

    pub(super) fn evidence_document_visible_to_runtime(
        &self,
        document: &GovernedEvidenceDocument,
    ) -> bool {
        self.evidence_document_visible_to_subject(
            document,
            &self.config.scoped_runtime.mounted_subject_id,
        )
    }

    pub(super) fn evidence_document_matches_governed_facet(
        &self,
        document: &GovernedEvidenceDocument,
        facet: &MemoryFacetIndexDoc,
    ) -> bool {
        self.evidence_document_visible_to_runtime(document)
            && facet.owner_ref.owner_plane == GovernedMemoryOwnerPlane::EvidenceDocument
            && facet.owner_ref.owner_id == document.document_id
            && facet.schema_version == bm_core::memory::MEMORY_FACET_SCHEMA_VERSION
            && facet.status == MemoryFacetStatus::Active
            && facet.memory_space_id == self.config.memory_space_id
            && facet.privacy == document.privacy
            && facet.owner_revision == document.owner_revision
            && facet
                .subject_ids
                .iter()
                .any(|subject_id| subject_id == document.mounted_subject_id.trim())
    }

    pub(super) fn memory_facet_owner_version_map(
        versions: &[MemoryFacetOwnerVersion],
        stage: &'static str,
    ) -> Result<BTreeMap<GovernedMemoryOwnerRef, MemoryFacetOwnerVersion>> {
        let mut by_owner = BTreeMap::new();
        for version in versions {
            if by_owner
                .insert(version.owner_ref.clone(), version.clone())
                .is_some()
            {
                return Err(Error::config(stage, "memory_facet_owner_version_duplicate"));
            }
        }
        Ok(by_owner)
    }

    pub(super) fn memory_facet_posting_revision_map(
        revisions: &[MemoryFacetPostingRevision],
    ) -> Result<BTreeMap<String, MemoryFacetPostingRevision>> {
        let mut by_posting = BTreeMap::new();
        for revision in revisions {
            if by_posting
                .insert(revision.posting_key.clone(), revision.clone())
                .is_some()
            {
                return Err(Error::config(
                    "memory_facet_manifest_plan",
                    "memory_facet_posting_revision_duplicate",
                ));
            }
        }
        Ok(by_posting)
    }

    pub(super) fn long_term_facet_index_doc(
        &self,
        entry: &LongTermMemoryEntry,
    ) -> Result<MemoryFacetIndexDoc> {
        let projected =
            governed_indexes::project_long_term_evidence(&self.config.store_platform, entry, &[])?;
        build_long_term_memory_facet_index_doc(
            &projected,
            self.config.memory_space_id.clone(),
            self.governed_long_term_facet_index_subject_ids(),
            1,
        )
        .map_err(|error| Error::config("memory_facet_index_plan", error.to_string()))
    }

    pub(super) fn plan_governed_owner_facet_index_changes(
        &self,
        changes: BTreeMap<GovernedMemoryOwnerRef, Option<Box<MemoryFacetIndexDoc>>>,
        facet_scope_id: &str,
    ) -> Result<MemoryStoreMutationPlan> {
        let platform = &self.config.store_platform;
        governed_indexes::plan_governed_owner_facet_index_changes(
            platform,
            &self.config.memory_space_id,
            changes,
            facet_scope_id,
        )
    }

    pub(super) fn plan_long_term_facet_index_mutations_for_store_mutations(
        &self,
        long_term_mutations: &[Mutation],
        preconditions: &[Precondition],
    ) -> Result<MemoryStoreMutationPlan> {
        let mut changes = BTreeMap::new();
        for mutation in long_term_mutations {
            match mutation {
                Mutation::PutJson {
                    namespace, value, ..
                } if namespace == "long_term" => {
                    let entry = serde_json::from_value::<LongTermMemoryEntry>(value.clone())
                        .map_err(|error| {
                            Error::config("memory_facet_index_plan", error.to_string())
                        })?;
                    changes.insert(
                        GovernedMemoryOwnerRef::new(
                            GovernedMemoryOwnerPlane::LongTerm,
                            entry.id.clone(),
                        ),
                        Some(Box::new(self.long_term_facet_index_doc(&entry)?)),
                    );
                }
                Mutation::PutJson {
                    namespace, value, ..
                } if namespace
                    == crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE =>
                {
                    let material =
                        serde_json::from_value::<LongTermMemoryVersionMaterial>(value.clone())
                            .map_err(|error| {
                                Error::config("memory_facet_index_plan", error.to_string())
                            })?;
                    let entry = material.to_current_projection()?;
                    changes.insert(
                        material.owner_ref,
                        Some(Box::new(self.long_term_facet_index_doc(&entry)?)),
                    );
                }
                Mutation::DeleteJson { namespace, key }
                    if namespace == "long_term" && !key.trim().is_empty() =>
                {
                    changes.insert(
                        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, key.trim()),
                        None,
                    );
                }
                Mutation::PutJson {
                    namespace, value, ..
                } if namespace
                    == crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE =>
                {
                    let head = serde_json::from_value::<LongTermMemoryHeadManifest>(value.clone())
                        .map_err(|error| {
                            Error::config("memory_facet_index_plan", error.to_string())
                        })?;
                    if head.terminal_transition_ref.is_some() {
                        changes.insert(head.owner_ref, None);
                    }
                }
                Mutation::DeleteJson { namespace, key }
                    if namespace
                        == crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE =>
                {
                    let value = preconditions
                        .iter()
                        .find_map(|precondition| match precondition {
                            Precondition::JsonExact {
                                namespace: expected_ns,
                                key: expected_key,
                                expected: value,
                            } if expected_ns == namespace && expected_key == key => Some(value),
                            _ => None,
                        })
                        .ok_or_else(|| {
                            Error::config(
                                "memory_facet_index_plan",
                                "long-term head delete requires an exact typed precondition",
                            )
                        })?;
                    let head = serde_json::from_value::<LongTermMemoryHeadManifest>(value.clone())
                        .map_err(|error| {
                            Error::config("memory_facet_index_plan", error.to_string())
                        })?;
                    changes.insert(head.owner_ref, None);
                }
                _ => {}
            }
        }
        self.plan_governed_owner_facet_index_changes(changes, self.config.memory_space_id.as_str())
    }
}

impl MemoryRuntime {
    pub(super) fn build_facet_recall_report(
        &self,
        context: FacetRecallBuildContext<'_>,
    ) -> RuntimeFacetRecallReport {
        let FacetRecallBuildContext {
            runtime_budget,
            read_view,
            long_term_memory_store,
            query_facets,
            source_candidate_ids,
            source_graph_anchor_candidate_ids,
            source_candidate_owner_refs,
            subject_visibility_denied_owner_refs,
            feature_flags,
        } = context;
        let passthrough = |index_report: MemoryFacetRecallIndexReport,
                           blocked_reasons: Vec<String>| {
            let rank_fusion_report = facet_rank_fusion_unavailable_report(
                source_graph_anchor_candidate_ids,
                &blocked_reasons,
            );
            let coverage_selection_report = facet_coverage_passthrough_report(
                source_graph_anchor_candidate_ids,
                &blocked_reasons,
            );
            RuntimeFacetRecallReport {
                index_report,
                graph_evidence: Vec::new(),
                rank_fusion_report,
                coverage_selection_report,
                graph_facet_context: GraphFacetPropagationContext::default(),
                candidate_owner_refs: source_candidate_owner_refs.clone(),
            }
        };

        if !feature_flags.facet_index {
            return passthrough(
                unavailable_memory_facet_index_report(
                    source_candidate_ids,
                    "memory_facet_index_disabled_for_ablation",
                ),
                vec!["memory_facet_index_disabled_for_ablation".to_string()],
            );
        }

        if query_facets.is_empty() {
            return passthrough(
                unavailable_memory_facet_index_report(
                    source_candidate_ids,
                    "memory_facet_query_facets_empty",
                ),
                vec!["memory_facet_query_facets_empty".to_string()],
            );
        }

        struct FacetRecallLane {
            scope_id: String,
            owner_plane: GovernedMemoryOwnerPlane,
            visible_subject_ids: Vec<String>,
            manifest: MemoryFacetIndexManifest,
            postings: Vec<MemoryFacetPostingDoc>,
        }

        let mut lane_specs: Vec<(String, GovernedMemoryOwnerPlane, Vec<String>)> = vec![(
            self.config.memory_space_id.clone(),
            GovernedMemoryOwnerPlane::LongTerm,
            self.governed_long_term_facet_index_subject_ids(),
        )];
        for scope_id in self.governed_evidence_facet_scope_ids() {
            lane_specs.push((
                scope_id.clone(),
                GovernedMemoryOwnerPlane::EvidenceDocument,
                vec![scope_id],
            ));
        }
        let mut lanes = Vec::new();
        let mut owner_scores = BTreeMap::<(String, GovernedMemoryOwnerRef), (u32, u32)>::new();
        let mut posting_key_lookup_count = 0_usize;
        let mut manifest_matched_posting_count = 0_usize;
        let mut posting_doc_read_count = 0_usize;
        let mut manifest_owner_doc_count = 0_usize;
        let mut manifest_posting_doc_count = 0_usize;
        let mut manifest_integrity_verified = true;
        let mut failures = Vec::new();
        let mut revisions = Vec::new();

        for (scope_id, owner_plane, visible_subject_ids) in lane_specs {
            let manifest_key =
                match memory_facet_manifest_key(&self.config.memory_space_id, &scope_id) {
                    Ok(key) => key,
                    Err(error) => {
                        return passthrough(
                            unavailable_memory_facet_index_report(
                                source_candidate_ids,
                                "memory_facet_manifest_scope_invalid",
                            ),
                            vec![error.to_string()],
                        );
                    }
                };
            let manifest = match read_view.json_docs_by_keys(
                MEMORY_FACET_POSTING_NAMESPACE,
                std::slice::from_ref(&manifest_key),
            ) {
                Ok(docs) => docs.into_iter().next().and_then(|doc| {
                    serde_json::from_value::<MemoryFacetIndexManifest>(doc.value).ok()
                }),
                Err(error) => {
                    return passthrough(
                        unavailable_memory_facet_index_report(
                            source_candidate_ids,
                            "memory_facet_manifest_read_failed",
                        ),
                        vec![format!(
                            "memory_facet_manifest_read_failed:{}",
                            error.stage()
                        )],
                    );
                }
            };
            let Some(manifest) = manifest else { continue };
            let verified_manifest = match verify_memory_facet_manifest(
                &self.config.memory_space_id,
                &scope_id,
                &manifest,
            ) {
                Ok(verified) => verified,
                Err(error) => {
                    return passthrough(
                        unavailable_memory_facet_index_report(
                            source_candidate_ids,
                            "memory_facet_manifest_contract_mismatch",
                        ),
                        vec![error.to_string()],
                    );
                }
            };
            let posting_keys = match query_facets
                .iter()
                .map(|facet| {
                    memory_facet_posting_key(&self.config.memory_space_id, &scope_id, facet)
                })
                .collect::<std::result::Result<Vec<_>, _>>()
            {
                Ok(keys) => keys,
                Err(error) => {
                    return passthrough(
                        unavailable_memory_facet_index_report(
                            source_candidate_ids,
                            "memory_facet_posting_scope_invalid",
                        ),
                        vec![error.to_string()],
                    );
                }
            };
            let posting_docs =
                match read_view.json_docs_by_keys(MEMORY_FACET_POSTING_NAMESPACE, &posting_keys) {
                    Ok(docs) => docs,
                    Err(error) => {
                        return passthrough(
                            unavailable_memory_facet_index_report(
                                source_candidate_ids,
                                "memory_facet_posting_read_failed",
                            ),
                            vec![format!(
                                "memory_facet_posting_read_failed:{}",
                                error.stage()
                            )],
                        );
                    }
                };
            let expected_posting_keys = posting_keys
                .iter()
                .filter(|posting_key| {
                    manifest
                        .posting_revisions
                        .iter()
                        .any(|membership| membership.posting_key == posting_key.as_str())
                })
                .cloned()
                .collect::<BTreeSet<_>>();
            let returned_posting_keys = posting_docs
                .iter()
                .map(|doc| doc.key.clone())
                .collect::<BTreeSet<_>>();
            posting_key_lookup_count = posting_key_lookup_count.saturating_add(posting_keys.len());
            manifest_matched_posting_count =
                manifest_matched_posting_count.saturating_add(expected_posting_keys.len());
            posting_doc_read_count = posting_doc_read_count.saturating_add(posting_docs.len());
            manifest_owner_doc_count =
                manifest_owner_doc_count.saturating_add(manifest.owner_doc_count);
            manifest_posting_doc_count =
                manifest_posting_doc_count.saturating_add(manifest.posting_doc_count);
            revisions.push(manifest.revision.to_string());
            if returned_posting_keys != expected_posting_keys
                || posting_docs.len() != expected_posting_keys.len()
            {
                manifest_integrity_verified = false;
                failures.push("memory_facet_posting_manifest_read_contract_mismatch".to_string());
                continue;
            }
            if posting_docs.len() > manifest.posting_doc_count {
                manifest_integrity_verified = false;
                failures.push("memory_facet_manifest_posting_count_underflow".to_string());
            }
            let mut postings = Vec::new();
            for posting_doc in posting_docs {
                match serde_json::from_value::<MemoryFacetPostingDoc>(posting_doc.value) {
                    Ok(posting) => match validate_memory_facet_posting_with_verified_manifest(
                        verified_manifest,
                        &posting,
                    ) {
                        Ok(_) if posting.posting_key == posting_doc.key => {
                            let posting_len = posting.owner_versions.len();
                            for membership in &posting.owner_versions {
                                if membership.owner_ref.owner_plane == owner_plane {
                                    super::recall_capsule_helpers::record_facet_posting_owner_score(
                                        &mut owner_scores,
                                        (scope_id.clone(), membership.owner_ref.clone()),
                                        posting_len,
                                    );
                                }
                            }
                            postings.push(posting);
                        }
                        Ok(_) => {
                            manifest_integrity_verified = false;
                            failures.push("memory_facet_posting_key_mismatch".to_string());
                        }
                        Err(error) => {
                            manifest_integrity_verified = false;
                            failures.push(error.to_string());
                        }
                    },
                    Err(error) => {
                        manifest_integrity_verified = false;
                        failures.push(format!(
                            "memory_facet_posting_decode_failed:{}:{error}",
                            posting_doc.key
                        ));
                    }
                }
            }
            lanes.push(FacetRecallLane {
                scope_id,
                owner_plane,
                visible_subject_ids,
                manifest,
                postings,
            });
        }
        if lanes.is_empty() {
            return passthrough(
                unavailable_memory_facet_index_report(
                    source_candidate_ids,
                    "memory_facet_index_not_loaded",
                ),
                vec!["memory_facet_index_not_loaded".to_string()],
            );
        }
        let max_docs = runtime_budget.facet_recall_budget.max_facet_index_docs_read;
        let doc_limit = max_docs.max(1);
        let doc_count = owner_scores.len();
        if doc_count > manifest_owner_doc_count {
            manifest_integrity_verified = false;
            failures.push("memory_facet_manifest_owner_count_underflow".to_string());
        }
        let max_long_term_joins = super::recall_capsule_helpers::facet_long_term_join_cap(
            runtime_budget.governed_state_budget.max_validity_joins,
        );
        let mut long_term_kept = 0_usize;
        let owner_refs = super::recall_capsule_helpers::rank_facet_owner_keys(owner_scores)
            .into_iter()
            .filter(|(_, owner_ref)| {
                if owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm {
                    if long_term_kept < max_long_term_joins {
                        long_term_kept += 1;
                        true
                    } else {
                        false
                    }
                } else {
                    true
                }
            })
            .collect::<Vec<_>>();
        let owner_key_lookup_count = owner_refs.len();
        if owner_key_lookup_count < doc_count {
            failures.push("memory_facet_long_term_join_budget_truncated".to_string());
        }
        if owner_key_lookup_count > doc_limit {
            failures.push("memory_facet_governed_owner_read_budget_exceeded".to_string());
            return passthrough(
                MemoryFacetRecallIndexReport {
                    owner: "bm-sdk::MemoryRuntime".to_string(),
                    used: false,
                    report_only: true,
                    fallback_full_scan: false,
                    source_candidate_count: source_candidate_ids.len(),
                    matched_source_candidate_count: 0,
                    posting_key_lookup_count,
                    manifest_matched_posting_count,
                    posting_doc_read_count,
                    owner_key_lookup_count,
                    owner_doc_read_count: 0,
                    exact_facet_match_count: 0,
                    expanded_facet_match_count: 0,
                    exact_facet_candidate_ids: Vec::new(),
                    expanded_facet_candidate_ids: Vec::new(),
                    manifest_owner_doc_count,
                    manifest_posting_doc_count,
                    manifest_integrity_verified: false,
                    index_revision: revisions.last().cloned(),
                    render_growth: 0,
                    failures: failures.clone(),
                },
                failures,
            );
        }
        if owner_refs.is_empty() {
            failures.push("memory_facet_governed_owner_read_empty".to_string());
            failures.sort();
            failures.dedup();
            return passthrough(
                MemoryFacetRecallIndexReport {
                    owner: "bm-sdk::MemoryRuntime".to_string(),
                    used: false,
                    report_only: true,
                    fallback_full_scan: false,
                    source_candidate_count: source_candidate_ids.len(),
                    matched_source_candidate_count: 0,
                    posting_key_lookup_count,
                    manifest_matched_posting_count,
                    posting_doc_read_count,
                    owner_key_lookup_count,
                    owner_doc_read_count: 0,
                    exact_facet_match_count: 0,
                    expanded_facet_match_count: 0,
                    exact_facet_candidate_ids: Vec::new(),
                    expanded_facet_candidate_ids: Vec::new(),
                    manifest_owner_doc_count,
                    manifest_posting_doc_count,
                    manifest_integrity_verified: false,
                    index_revision: revisions.last().cloned(),
                    render_growth: 0,
                    failures: failures.clone(),
                },
                failures,
            );
        }
        let owner_keys = match owner_refs
            .iter()
            .map(|(scope_id, owner_ref)| {
                scoped_memory_facet_owner_storage_key(
                    &self.config.memory_space_id,
                    scope_id,
                    owner_ref,
                )
                .map_err(|error| error.to_string())
            })
            .collect::<std::result::Result<Vec<_>, _>>()
        {
            Ok(keys) => keys,
            Err(error) => {
                failures.push(error);
                failures.sort();
                failures.dedup();
                return passthrough(
                    unavailable_memory_facet_index_report(
                        source_candidate_ids,
                        "memory_facet_owner_scope_invalid",
                    ),
                    failures,
                );
            }
        };
        let docs = match read_view.json_docs_by_keys(MEMORY_FACET_INDEX_NAMESPACE, &owner_keys) {
            Ok(docs) => docs,
            Err(error) => {
                return passthrough(
                    unavailable_memory_facet_index_report(
                        source_candidate_ids,
                        "memory_facet_index_read_failed",
                    ),
                    vec![format!("memory_facet_index_read_failed:{}", error.stage())],
                );
            }
        };
        let owner_doc_read_count = docs.len();
        if owner_doc_read_count != owner_keys.len() {
            manifest_integrity_verified = false;
            failures.push("memory_facet_owner_index_doc_missing".to_string());
        }
        if owner_doc_read_count == 0 {
            failures.push("memory_facet_governed_owner_read_empty".to_string());
            failures.sort();
            failures.dedup();
            return passthrough(
                MemoryFacetRecallIndexReport {
                    owner: "bm-sdk::MemoryRuntime".to_string(),
                    used: false,
                    report_only: true,
                    fallback_full_scan: false,
                    source_candidate_count: source_candidate_ids.len(),
                    matched_source_candidate_count: 0,
                    posting_key_lookup_count,
                    manifest_matched_posting_count,
                    posting_doc_read_count,
                    owner_key_lookup_count,
                    owner_doc_read_count,
                    exact_facet_match_count: 0,
                    expanded_facet_match_count: 0,
                    exact_facet_candidate_ids: Vec::new(),
                    expanded_facet_candidate_ids: Vec::new(),
                    manifest_owner_doc_count,
                    manifest_posting_doc_count,
                    manifest_integrity_verified: false,
                    index_revision: revisions.last().cloned(),
                    render_growth: 0,
                    failures: failures.clone(),
                },
                failures,
            );
        }
        let mut decoded_docs = Vec::new();
        for doc in docs {
            match serde_json::from_value::<MemoryFacetIndexDoc>(doc.value) {
                Ok(facet_doc) => decoded_docs.push(facet_doc),
                Err(error) => {
                    manifest_integrity_verified = false;
                    failures.push(format!(
                        "memory_facet_index_doc_decode_failed:{}:{error}",
                        doc.key
                    ));
                }
            }
        }
        let mut candidates = BTreeMap::<String, FacetRecallCandidate>::new();
        let mut exact_candidate_ids = Vec::new();
        let mut expanded_candidate_ids = Vec::new();
        let mut exact_doc_count = 0_usize;
        let mut expanded_doc_count = 0_usize;

        let verified_lanes = lanes
            .iter()
            .filter_map(|lane| {
                let verified_manifest = verify_memory_facet_manifest(
                    &self.config.memory_space_id,
                    &lane.scope_id,
                    &lane.manifest,
                )
                .ok()?;
                let verified_postings = lane
                    .postings
                    .iter()
                    .filter_map(|posting| {
                        validate_memory_facet_posting_with_verified_manifest(
                            verified_manifest,
                            posting,
                        )
                        .ok()
                        .map(|verified| (posting, verified))
                    })
                    .collect::<Vec<_>>();
                Some((lane, verified_manifest, verified_postings))
            })
            .collect::<Vec<_>>();

        for doc in decoded_docs {
            let Some((lane, verified_manifest, verified_postings)) =
                verified_lanes.iter().find(|(lane, _, _)| {
                    lane.owner_plane == doc.owner_ref.owner_plane
                        && doc.subject_ids.iter().any(|id| id == &lane.scope_id)
                })
            else {
                manifest_integrity_verified = false;
                failures.push("memory_facet_owner_lane_missing".to_string());
                continue;
            };
            let matching_postings = verified_postings
                .iter()
                .filter(|(posting, _)| {
                    posting
                        .owner_versions
                        .binary_search_by(|membership| membership.owner_ref.cmp(&doc.owner_ref))
                        .is_ok()
                })
                .map(|(_, verified)| *verified)
                .collect::<Vec<_>>();
            if matching_postings.is_empty()
                || validate_memory_facet_owner_for_verified_postings(
                    *verified_manifest,
                    &matching_postings,
                    &doc,
                )
                .is_err()
            {
                manifest_integrity_verified = false;
                failures.push("memory_facet_read_chain_contract_mismatch".to_string());
                continue;
            }
            if subject_visibility_denied_owner_refs.contains(&doc.owner_ref) {
                continue;
            }
            let owner = match self.load_governed_recall_owner_material(
                read_view,
                long_term_memory_store,
                &doc.owner_ref,
            ) {
                Ok(Some(owner)) => owner,
                Ok(None) => {
                    manifest_integrity_verified = false;
                    failures.push("memory_facet_owner_record_unavailable".to_string());
                    continue;
                }
                Err(error) => {
                    manifest_integrity_verified = false;
                    failures.push(format!("memory_facet_owner_read_failed:{}", error.stage()));
                    continue;
                }
            };
            let visible = match &owner {
                GovernedRecallOwnerMaterial::LongTerm(entry) => facet_doc_visible_to_runtime(
                    &doc,
                    entry,
                    &self.config.memory_space_id,
                    &lane.visible_subject_ids,
                ),
                GovernedRecallOwnerMaterial::EvidenceDocument(document) => {
                    self.evidence_document_matches_governed_facet(document, &doc)
                }
            };
            if !visible {
                manifest_integrity_verified = false;
                failures.push("memory_facet_owner_index_contract_mismatch".to_string());
                continue;
            }
            revisions.push(doc.facet_index_revision.to_string());
            let exact_match = doc
                .exact_facets
                .iter()
                .any(|facet| facet_matches_query(facet, query_facets));
            let expanded_match = doc
                .expanded_facets
                .iter()
                .any(|facet| facet_matches_query(facet, query_facets));
            if !exact_match && !expanded_match {
                continue;
            }
            let owner_evidence_bindings = match owner.evidence_bindings() {
                Ok(bindings) => bindings,
                Err(error) => {
                    manifest_integrity_verified = false;
                    failures.push(format!(
                        "memory_facet_owner_evidence_binding_invalid:{}",
                        error.stage()
                    ));
                    continue;
                }
            };
            let evidence_refs = owner_evidence_bindings
                .iter()
                .map(|binding| binding.safe_evidence_ref().to_string())
                .collect::<Vec<_>>();
            let evidence_groups = owner_evidence_bindings
                .iter()
                .map(|binding| binding.canonical_evidence_group().to_string())
                .collect::<Vec<_>>();
            let candidate_id = governed_memory_recall_candidate_id(&doc.owner_ref);
            let entry =
                candidates
                    .entry(candidate_id.clone())
                    .or_insert_with(|| FacetRecallCandidate {
                        owner_ref: doc.owner_ref.clone(),
                        candidate_id: candidate_id.clone(),
                        exact_rank: None,
                        expanded_rank: None,
                        evidence_refs: evidence_refs.clone(),
                        evidence_groups: evidence_groups.clone(),
                        observed_at: owner.observed_at().max(doc.updated_at),
                    });
            if exact_match {
                exact_doc_count = exact_doc_count.saturating_add(1);
                push_unique_string(&mut exact_candidate_ids, candidate_id.clone());
                entry.exact_rank = Some(exact_candidate_ids.len());
            }
            if expanded_match {
                expanded_doc_count = expanded_doc_count.saturating_add(1);
                push_unique_string(&mut expanded_candidate_ids, candidate_id);
                entry.expanded_rank = Some(expanded_candidate_ids.len());
            }
        }

        let max_exact = runtime_budget
            .facet_recall_budget
            .max_facet_anchor_candidates
            .max(1);
        if exact_candidate_ids.len() > max_exact {
            exact_candidate_ids.truncate(max_exact);
            failures.push("memory_facet_anchor_candidates_budget_truncated".to_string());
        }
        let max_expanded = runtime_budget
            .facet_recall_budget
            .max_facet_expanded_candidates
            .max(1);
        if expanded_candidate_ids.len() > max_expanded {
            expanded_candidate_ids.truncate(max_expanded);
            failures.push("memory_facet_expanded_candidates_budget_truncated".to_string());
        }
        candidates.retain(|candidate_id, _| {
            exact_candidate_ids
                .iter()
                .any(|candidate| candidate == candidate_id)
                || expanded_candidate_ids
                    .iter()
                    .any(|candidate| candidate == candidate_id)
        });

        revisions.sort();
        revisions.dedup();
        let matched_source_candidate_count = candidates
            .keys()
            .filter(|candidate_id| {
                source_candidate_ids
                    .iter()
                    .any(|source| source == *candidate_id)
            })
            .count();
        let mut index_report = MemoryFacetRecallIndexReport {
            owner: "bm-sdk::MemoryRuntime".to_string(),
            used: true,
            report_only: false,
            fallback_full_scan: false,
            source_candidate_count: source_candidate_ids.len(),
            matched_source_candidate_count,
            posting_key_lookup_count,
            manifest_matched_posting_count,
            posting_doc_read_count,
            owner_key_lookup_count,
            owner_doc_read_count,
            exact_facet_match_count: exact_doc_count,
            expanded_facet_match_count: expanded_doc_count,
            exact_facet_candidate_ids: exact_candidate_ids.clone(),
            expanded_facet_candidate_ids: expanded_candidate_ids.clone(),
            manifest_owner_doc_count,
            manifest_posting_doc_count,
            manifest_integrity_verified,
            index_revision: revisions.last().cloned(),
            render_growth: 0,
            failures,
        };
        if candidates.is_empty() {
            index_report
                .failures
                .push("memory_facet_index_no_query_match".to_string());
        }
        index_report.failures.sort();
        index_report.failures.dedup();

        let rank_fusion_report = build_facet_rank_fusion_report(
            source_graph_anchor_candidate_ids,
            &exact_candidate_ids,
            &expanded_candidate_ids,
        );
        if !feature_flags.rank_fusion {
            let blocked_reasons =
                vec!["memory_facet_rank_fusion_disabled_for_ablation".to_string()];
            let rank_fusion_report = facet_rank_fusion_unavailable_report(
                source_graph_anchor_candidate_ids,
                &blocked_reasons,
            );
            let coverage_selection_report = facet_coverage_passthrough_report(
                source_graph_anchor_candidate_ids,
                &blocked_reasons,
            );
            return RuntimeFacetRecallReport {
                index_report,
                graph_evidence: Vec::new(),
                rank_fusion_report,
                coverage_selection_report,
                graph_facet_context: GraphFacetPropagationContext::default(),
                candidate_owner_refs: merged_candidate_owner_refs(
                    source_candidate_owner_refs,
                    &candidates,
                ),
            };
        }
        let max_selected = runtime_budget.graph_expansion_budget.max_seed_candidates;
        let coverage_selection_report = if feature_flags.coverage_selection {
            build_facet_coverage_selection_report(&rank_fusion_report, &candidates, max_selected)
        } else {
            build_facet_rank_order_selection_report(
                &rank_fusion_report,
                max_selected,
                "memory_facet_coverage_selection_disabled_for_ablation",
            )
        };
        let graph_evidence = build_facet_graph_evidence(
            &coverage_selection_report.selected_candidate_ids,
            &candidates,
        );
        let graph_facet_context = build_graph_facet_propagation_context(
            &exact_candidate_ids,
            &expanded_candidate_ids,
            &coverage_selection_report,
            &candidates,
        );

        RuntimeFacetRecallReport {
            index_report,
            graph_evidence,
            rank_fusion_report,
            coverage_selection_report,
            graph_facet_context,
            candidate_owner_refs: merged_candidate_owner_refs(
                source_candidate_owner_refs,
                &candidates,
            ),
        }
    }
}

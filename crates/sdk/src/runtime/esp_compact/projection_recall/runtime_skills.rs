//! Bounded ESP `RuntimeSkill` recall & premise evaluation sibling stage (`W0-4B` / `F-04`).
//!
//! Runs as a sibling `#[inline(never)]` phase for both `recall_boxed` and `project_internal_boxed`,
//! enforcing privacy, dynamic budget, deep-source profile guards, deterministic candidate selection,
//! and immediate `drop(plan)` to stay within ESP32 Xtensa stack and RAM ceilings.

use bm_core::budget::RuntimeBudgetReport;
use bm_core::compact_runtime::digest::digest_json_parts_hex;
use bm_core::compact_runtime::CompactSortExt;
use bm_core::skills::{
    build_runtime_skill_recall_plan_boxed, runtime_skill_projection_candidate_ref,
    RuntimeSkillApplicabilityContext, RuntimeSkillApplicabilityTarget, RuntimeSkillAvailability,
    RuntimeSkillDeliveryDropReason, RuntimeSkillLifecycleState, RuntimeSkillOperationAuthorityRef,
    RuntimeSkillOwnerBinding, RuntimeSkillOwnerLocator, RuntimeSkillOwnerRecord,
    RuntimeSkillOwningScope, RuntimeSkillPremise, RuntimeSkillPremiseObservation,
    RuntimeSkillProceduralContent, RuntimeSkillRecallAuthority, RuntimeSkillRecallBudgetAuthority,
    RuntimeSkillRecallQuery, RuntimeSkillScopeManifest,
};
use bm_core::{Error, Result};

use crate::governed_report::{
    empty_premise_decision_counts, empty_premise_source_counts, PremiseSafeSummaryV1,
};

use super::MemoryRuntime;

pub(super) struct EspEvaluatedRuntimeSkill {
    pub locator: RuntimeSkillOwnerLocator,
    pub candidate_ref: String,
    pub content_digest: String,
    pub procedural_content: Option<RuntimeSkillProceduralContent>,
    pub matched: bool,
    pub selected: bool,
    pub drop_reasons: Vec<RuntimeSkillDeliveryDropReason>,
}

#[derive(Clone, Debug)]
pub(super) struct EspGovernedProceduralSummary {
    pub premise: PremiseSafeSummaryV1,
    pub privacy_suppression_count: u64,
    pub profile_suppression_count: u64,
    pub budget_suppression_count: u64,
}

impl EspGovernedProceduralSummary {
    pub(super) fn empty() -> Self {
        Self {
            premise: PremiseSafeSummaryV1 {
                source_counts: empty_premise_source_counts(),
                decision_counts: empty_premise_decision_counts(),
                required_failure_count: 0,
            },
            privacy_suppression_count: 0,
            profile_suppression_count: 0,
            budget_suppression_count: 0,
        }
    }
}

pub(super) struct EspRuntimeSkillEvaluation {
    pub items: Vec<EspEvaluatedRuntimeSkill>,
    pub summary: EspGovernedProceduralSummary,
}

impl EspRuntimeSkillEvaluation {
    pub(super) fn empty() -> Self {
        Self {
            items: Vec::new(),
            summary: EspGovernedProceduralSummary::empty(),
        }
    }
}

#[inline(never)]
fn derive_esp_runtime_skill_operation_authority_ref(
    budget_report_id: &str,
    profile_str: &str,
    query_time: u64,
    query: &RuntimeSkillRecallQuery,
    subject_digest: Option<&str>,
    shared_digest: Option<&str>,
) -> Result<RuntimeSkillOperationAuthorityRef> {
    let hex = digest_json_parts_hex(&[
        &"bm/esp/rskill_op/1",
        &budget_report_id,
        &profile_str,
        &query_time,
        query,
        &subject_digest,
        &shared_digest,
    ])
    .map_err(|err| Error::config("runtime_skill_operation_authority_ref", err.to_string()))?;
    RuntimeSkillOperationAuthorityRef::try_new(format!("runtime_skill_operation:sha256:{hex}"))
}

#[inline(never)]
fn relevant_esp_observations_for_owner(
    configured: &[RuntimeSkillPremiseObservation],
    owner: &RuntimeSkillOwnerRecord,
) -> Vec<RuntimeSkillPremiseObservation> {
    let mut out = Vec::new();
    for obs in configured {
        let relevant = match obs {
            RuntimeSkillPremiseObservation::RegisteredCapability { capability_id, .. } => {
                owner.intrinsic_contract.premises.iter().any(|req| {
                    matches!(
                        &req.premise,
                        RuntimeSkillPremise::RegisteredCapability {
                            capability_id: req_id,
                            ..
                        } if req_id == capability_id
                    )
                })
            }
            RuntimeSkillPremiseObservation::OpaquePresenceAttestation { handle_ref, .. } => {
                owner.intrinsic_contract.premises.iter().any(|req| {
                    matches!(
                        &req.premise,
                        RuntimeSkillPremise::OpaquePresenceAttestation {
                            handle_ref: req_ref,
                        } if req_ref == handle_ref
                    )
                })
            }
            RuntimeSkillPremiseObservation::GovernedEnvironmentEvidence { .. }
            | RuntimeSkillPremiseObservation::TaskEvidence { .. } => false,
        };
        if relevant {
            out.push(obs.clone());
        }
    }
    out
}

fn has_deep_source_premise(owner: &RuntimeSkillOwnerRecord) -> bool {
    owner.intrinsic_contract.premises.iter().any(|req| {
        matches!(
            req.premise,
            RuntimeSkillPremise::GovernedEnvironmentEvidence { .. }
                | RuntimeSkillPremise::TaskEvidence { .. }
        )
    })
}

impl MemoryRuntime {
    #[inline(never)]
    fn merged_esp_skill_applicability(&self) -> Result<RuntimeSkillApplicabilityContext> {
        let conv = self.procedural_applicability_for_conversation(
            self.config.scope.conversation_id_or_chat_id(),
        )?;
        let mut targets = self
            .config
            .runtime_skill_applicability_context
            .targets
            .clone();
        if let Some(project_id) = conv.project_id {
            targets.push(RuntimeSkillApplicabilityTarget::Project { project_id });
        }
        if let Some(workspace_id) = conv.workspace_id {
            targets.push(RuntimeSkillApplicabilityTarget::Workspace { workspace_id });
        }
        if let Some(conversation_id) = conv.conversation_id {
            targets.push(RuntimeSkillApplicabilityTarget::Conversation { conversation_id });
        }
        RuntimeSkillApplicabilityContext::try_new(targets)
    }

    #[inline(never)]
    pub(super) fn evaluate_esp_runtime_skills(
        &self,
        query_text: &str,
        budget: &RuntimeBudgetReport,
        query_time: u64,
    ) -> Result<Box<EspRuntimeSkillEvaluation>> {
        if !self.capabilities.governed_state.procedural_recall.visible
            || !self.procedural_subject_active()
        {
            return Ok(Box::new(EspRuntimeSkillEvaluation::empty()));
        }
        let Ok(query) = RuntimeSkillRecallQuery::try_from_text(query_text) else {
            return Ok(Box::new(EspRuntimeSkillEvaluation::empty()));
        };
        let query_time = query_time.max(1);
        let applicability = self.merged_esp_skill_applicability()?;
        let gov = &budget.governed_state_budget;
        let max_retained = gov.max_retained_runtime_skill_owners_per_scope.max(1);
        let max_lineage = gov.max_runtime_skill_lineage_depth.max(1);
        let max_candidates = gov.max_procedural_candidates.max(1);
        let max_premises = gov.max_premises_per_skill.max(1);
        let max_premise_reads = gov.max_premise_evidence_reads.max(1);

        let authority = RuntimeSkillRecallAuthority::try_new(
            true,
            false,
            false,
            Some(self.config.subject_id.clone()),
        )?;
        let recall_budget = RuntimeSkillRecallBudgetAuthority::try_new(
            max_retained,
            max_lineage,
            max_candidates,
            max_premises,
            max_premise_reads,
        )?;

        let mut summary = EspGovernedProceduralSummary::empty();
        let mut eligible = Vec::<Box<RuntimeSkillOwnerRecord>>::new();
        for scope in self.skill_scopes() {
            let (rows, excess) = self.scope_records_raw_bounded(&scope, max_retained)?;
            summary.budget_suppression_count =
                summary.budget_suppression_count.saturating_add(excess);
            for rec in rows {
                // Guard 0: privacy suppression before candidate slot allocation.
                if !authority.privacy_allows(&rec.owning_scope, rec.privacy_class) {
                    summary.privacy_suppression_count =
                        summary.privacy_suppression_count.saturating_add(1);
                    continue;
                }
                // Guard A: dynamic lineage depth and premises-per-skill budget guard.
                if usize::try_from(rec.owner_revision)
                    .ok()
                    .is_none_or(|d| d == 0 || d > max_lineage)
                    || rec.intrinsic_contract.premises.len() > max_premises
                {
                    summary.budget_suppression_count =
                        summary.budget_suppression_count.saturating_add(1);
                    continue;
                }
                // Guard B: ESP deep-source profile guard keeps `esp_deep_sources_zero` invariant.
                if has_deep_source_premise(&rec) {
                    summary.profile_suppression_count =
                        summary.profile_suppression_count.saturating_add(1);
                    continue;
                }
                eligible.push(rec);
            }
        }

        // Guard C: precompute 1-byte priority rank once per record before sorting and
        // truncating to `max_procedural_candidates`, so active query-matching skills are
        // never starved by newer unrelated skills or disabled/retired tombstones.
        let mut ranked: Vec<(u8, Box<RuntimeSkillOwnerRecord>)> = eligible
            .into_iter()
            .map(|rec| {
                let active = rec.lifecycle.availability == RuntimeSkillAvailability::Enabled
                    && rec.lifecycle.state == RuntimeSkillLifecycleState::Active;
                let query_matched = rec.matches_query(&query);
                let applicability_matched =
                    applicability.satisfies(&rec.intrinsic_contract.applicability);
                let rank = ((active as u8) << 2)
                    | ((query_matched as u8) << 1)
                    | (applicability_matched as u8);
                (rank, rec)
            })
            .collect();
        ranked.compact_sort_by(|(ra, a), (rb, b)| {
            rb.cmp(ra)
                .then_with(|| b.lifecycle.updated_at.cmp(&a.lifecycle.updated_at))
                .then_with(|| a.owner_ref.owner_id.cmp(&b.owner_ref.owner_id))
        });
        if ranked.len() > max_candidates {
            let overflow = (ranked.len() - max_candidates) as u64;
            summary.budget_suppression_count =
                summary.budget_suppression_count.saturating_add(overflow);
            ranked.truncate(max_candidates);
        }
        let eligible: Vec<Box<RuntimeSkillOwnerRecord>> =
            ranked.into_iter().map(|(_, rec)| rec).collect();

        let mut subject_recs = Vec::new();
        let mut shared_recs = Vec::new();
        for rec in eligible {
            match rec.owning_scope {
                RuntimeSkillOwningScope::Subject { .. } => subject_recs.push(rec),
                RuntimeSkillOwningScope::SharedProgram => shared_recs.push(rec),
            }
        }
        if subject_recs.is_empty() && shared_recs.is_empty() {
            return Ok(Box::new(EspRuntimeSkillEvaluation {
                items: Vec::new(),
                summary,
            }));
        }

        let subject_manifest = if subject_recs.is_empty() {
            None
        } else {
            let scope = RuntimeSkillOwningScope::Subject {
                mounted_subject_id: self.config.subject_id.clone(),
            };
            let bindings = subject_recs
                .iter()
                .map(|r| RuntimeSkillOwnerBinding::from_record(r))
                .collect::<Result<Vec<_>>>()?;
            Some(Box::new(RuntimeSkillScopeManifest::build(
                1,
                self.memory_space_id(),
                scope,
                bindings,
                max_retained,
            )?))
        };
        let shared_manifest = if shared_recs.is_empty() {
            None
        } else {
            let bindings = shared_recs
                .iter()
                .map(|r| RuntimeSkillOwnerBinding::from_record(r))
                .collect::<Result<Vec<_>>>()?;
            Some(Box::new(RuntimeSkillScopeManifest::build(
                1,
                self.memory_space_id(),
                RuntimeSkillOwningScope::SharedProgram,
                bindings,
                max_retained,
            )?))
        };

        let op_authority_ref = derive_esp_runtime_skill_operation_authority_ref(
            &budget.report_id,
            self.config.profile.as_str(),
            query_time,
            &query,
            subject_manifest
                .as_deref()
                .map(|m| m.bindings_digest.as_str()),
            shared_manifest
                .as_deref()
                .map(|m| m.bindings_digest.as_str()),
        )?;

        let mut items = Vec::with_capacity(subject_recs.len() + shared_recs.len());
        let scoped_batches = [
            (subject_manifest.as_deref(), subject_recs),
            (shared_manifest.as_deref(), shared_recs),
        ];
        for (manifest_opt, recs) in scoped_batches {
            let Some(manifest) = manifest_opt else {
                continue;
            };
            for rec in recs {
                let obs = relevant_esp_observations_for_owner(
                    &self.config.runtime_skill_premise_observations,
                    &rec,
                );
                if obs.len() > max_premise_reads {
                    summary.budget_suppression_count =
                        summary.budget_suppression_count.saturating_add(1);
                    continue;
                }
                let plan = build_runtime_skill_recall_plan_boxed(
                    &rec,
                    manifest,
                    op_authority_ref.clone(),
                    query_time,
                    query.clone(),
                    applicability.clone(),
                    obs,
                    authority.clone(),
                    recall_budget,
                )?;
                let premise_report = plan.premise_report();
                summary.premise.required_failure_count = summary
                    .premise
                    .required_failure_count
                    .saturating_add(premise_report.required_failure_count);
                for item in &premise_report.items {
                    if let Some(cnt) = summary.premise.source_counts.get_mut(&item.source) {
                        *cnt = cnt.saturating_add(1);
                    }
                    if let Some(cnt) = summary.premise.decision_counts.get_mut(&item.decision) {
                        *cnt = cnt.saturating_add(1);
                    }
                }
                if plan
                    .drop_reasons()
                    .contains(&RuntimeSkillDeliveryDropReason::PrivacyBlocked)
                {
                    summary.privacy_suppression_count =
                        summary.privacy_suppression_count.saturating_add(1);
                    drop(plan);
                    continue;
                }
                let candidate_ref = runtime_skill_projection_candidate_ref(&plan)?;
                let matched = plan.matched();
                let selected = plan.selected();
                let mut drop_reasons = plan.drop_reasons().to_vec();
                drop_reasons.compact_sort();
                drop_reasons.dedup();
                drop(plan);
                let locator = RuntimeSkillOwnerLocator::from_record(&rec);
                let content_digest = rec.content_digest.clone();
                let procedural_content = if selected {
                    Some(rec.procedural_content.clone())
                } else {
                    None
                };
                items.push(EspEvaluatedRuntimeSkill {
                    locator,
                    candidate_ref,
                    content_digest,
                    procedural_content,
                    matched,
                    selected,
                    drop_reasons,
                });
            }
        }
        Ok(Box::new(EspRuntimeSkillEvaluation { items, summary }))
    }
}

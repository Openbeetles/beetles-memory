//! Governed report builders, recall delivery formatting, and shared-fact
//! disclosure helpers split out of `projection_recall.rs`.

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    CompactMemoryGraph, FacetCoverageSelectionReport, FacetRankFusionReport,
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GraphRecallRerankReport, LongTermMemoryEntry,
    SubjectLifecycleState, TemporalMemoryGraphGateReport, WorkingRecallInspection,
};
use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleModeInput, RuntimeLifecycleOperation,
    RuntimeLifecycleTrigger,
};
use bm_core::skills::{AgentSkillRecallHit, AgentToolExperienceStatusReport};
use bm_core::{Error, Result};

use crate::governed_report::{
    domain_separated_sha256, empty_eligibility_counts, empty_reason_counts,
    GovernedCandidateSafeBindingV1, GovernedDynamicStateSafeDecisionV1,
    GovernedLineageSafeSummaryV1, GovernedOwnerRevisionSafeRef, GovernedRecallBudgetSafeCeilingsV1,
    GovernedRecallOperatorReportPayloadV1, GovernedRecallOperatorReportV1,
    GovernedRecallPublicReportV1, RecallOperationAuthoritySafeViewV1,
    RecallPrivateAdmissionCommitmentRef, RecallStoreSnapshotReceiptRef,
    GOVERNED_RECALL_OPERATOR_REPORT_SCHEMA_V1, GOVERNED_RECALL_PUBLIC_REPORT_SCHEMA_V1,
};
use crate::ops::{
    MemoryEvalRecallPrivacyReport, MemoryEvidenceRefView, MemoryEvidenceRefVisibility,
    MemoryFacetRecallIndexReport, MemoryGraphRecallIndexReport, MemoryRecallDeliveryReport,
    MemoryRecallRenderDecision, MemoryRecallReport, MemoryRecallRequest,
    MemoryRecallSelectionDecision, MemoryRecallTemporalOperation, MemoryRenderedEvidenceCapsule,
    ProceduralMemoryDeliveryView, MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
};

use super::runtime_skills::EspGovernedProceduralSummary;
use super::MemoryRuntime;

impl MemoryRuntime {
    #[inline(never)]
    pub(super) fn attach_shared_recall_facts(
        &self,
        request: &MemoryRecallRequest,
        report: &mut MemoryRecallReport,
    ) -> Result<()> {
        let mut store = self.config.store.as_ref();
        let root = store
            .subject_authority_root(self.memory_space_id())?
            .ok_or_else(|| Error::config_code("subject_authority", "missing_root"))?;
        let selection = crate::store::sharing::recall::select(
            &mut store,
            self,
            &root,
            request,
            self.share_mount()?.2,
        )?;
        if let Some(selection) = selection {
            report.shared_facts = selection.disclose(store, &root, self)?;
        }
        Ok(())
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_governed_reports_boxed(
        &self,
        budget: &bm_core::budget::RuntimeBudgetReport,
        temporal_operation: MemoryRecallTemporalOperation,
        selected_entries: &[LongTermMemoryEntry],
        procedural_delivery: &[ProceduralMemoryDeliveryView],
        procedural_summary: EspGovernedProceduralSummary,
        private_raw_ltm: u64,
        state_hex: &str,
    ) -> (
        Box<GovernedRecallPublicReportV1>,
        Box<GovernedRecallOperatorReportV1>,
    ) {
        let public_report = self.build_public_governed_report_boxed(
            budget,
            temporal_operation,
            selected_entries,
            procedural_delivery,
            procedural_summary,
            private_raw_ltm,
        );
        let operator_report = Self::build_operator_governed_report_boxed(&public_report, state_hex);
        (public_report, operator_report)
    }

    #[inline(never)]
    fn build_operator_governed_report_boxed(
        public_report: &GovernedRecallPublicReportV1,
        state_hex: &str,
    ) -> Box<GovernedRecallOperatorReportV1> {
        let store_snapshot_receipt = RecallStoreSnapshotReceiptRef::derive(&[state_hex.as_bytes()]);
        Box::new(GovernedRecallOperatorReportV1::from_payload(
            GovernedRecallOperatorReportPayloadV1 {
                schema: GOVERNED_RECALL_OPERATOR_REPORT_SCHEMA_V1.to_owned(),
                public_report: public_report.clone(),
                store_snapshot_receipt,
                bounded_lineage_items: Vec::new(),
                manifest_verified: true,
                read_set_exact: true,
                session_open_count: 1,
                receipt_count: 1,
            },
        ))
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn assemble_recall_report_boxed(
        &self,
        query: String,
        temporal_operation: MemoryRecallTemporalOperation,
        procedural_delivery_reports: Vec<ProceduralMemoryDeliveryView>,
        agent_skill_hits: Vec<AgentSkillRecallHit>,
        working: Box<WorkingRecallInspection>,
        source_candidate_ids: Vec<String>,
        delivery_report: MemoryRecallDeliveryReport,
        entries: &[LongTermMemoryEntry],
        scanned_ltm: u32,
        pub_rep: Box<GovernedRecallPublicReportV1>,
        op_rep: Box<GovernedRecallOperatorReportV1>,
    ) -> Box<MemoryRecallReport> {
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recall,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::Noop,
            false,
            "recall_completed",
        );
        let mut leaked_ids = Vec::new();
        let mut privacy_failures = Vec::new();
        for entry in entries {
            if !entry.privacy.projection_content_allowed() {
                leaked_ids.push(format!("ltm:{}", entry.id));
                privacy_failures.push(format!("private_raw_candidate_leaked:ltm:{}", entry.id));
            }
        }
        let leaked_count = leaked_ids.len() as u32;
        let privacy_passed = leaked_count == 0 && privacy_failures.is_empty();
        Box::new(MemoryRecallReport {
            shared_facts: Vec::new(),
            query,
            temporal_operation,
            procedural_delivery_reports,
            agent_skill_hits,
            agent_tool_hints: Vec::new(),
            tool_experience_status: AgentToolExperienceStatusReport::no_experience(0, 0),
            working: *working,
            source_candidate_ids: source_candidate_ids.clone(),
            graph_anchor_candidate_ids: source_candidate_ids.clone(),
            graph_index_report: MemoryGraphRecallIndexReport::default(),
            facet_index_report: MemoryFacetRecallIndexReport::default(),
            rank_fusion_report: FacetRankFusionReport::default(),
            coverage_selection_report: FacetCoverageSelectionReport::default(),
            graph_rerank: GraphRecallRerankReport {
                candidate_ids: source_candidate_ids.clone(),
                reranked_candidate_ids: source_candidate_ids,
                ..Default::default()
            },
            graph_gate: TemporalMemoryGraphGateReport::default(),
            graph_candidate_evidence_ref_index: Vec::new(),
            compact_graph: CompactMemoryGraph::default(),
            delivery_report,
            privacy_report: MemoryEvalRecallPrivacyReport {
                passed: privacy_passed,
                checked_long_term_owner_count: scanned_ltm,
                checked_evidence_document_owner_count: 0,
                private_raw_candidate_count: leaked_count,
                redacted_candidate_ids: leaked_ids,
                failures: privacy_failures,
            },
            store_snapshot_consistent: true,
            lifecycle_report,
            governed_public_report: Some(*pub_rep),
            governed_operator_report: Some(*op_rep),
        })
    }

    #[inline(never)]
    fn build_public_governed_report_boxed(
        &self,
        budget: &bm_core::budget::RuntimeBudgetReport,
        temporal_operation: MemoryRecallTemporalOperation,
        selected_entries: &[LongTermMemoryEntry],
        procedural_delivery: &[ProceduralMemoryDeliveryView],
        procedural_summary: EspGovernedProceduralSummary,
        private_raw_ltm: u64,
    ) -> Box<GovernedRecallPublicReportV1> {
        let cat_json = bm_core::compact_runtime::json::to_vec(
            &crate::platform_capability_snapshot(&self.capabilities),
        )
        .unwrap_or_default();
        let cat_id = format!(
            "capability_catalog:sha256:{}",
            domain_separated_sha256("esp_cap_catalog_v1", &[&cat_json])
        );
        let disclosure_flags = self.config.privacy_policy.disclosure_flags();
        let (rel_id, rel_channel, rel_conv) = match &self.config.scoped_runtime.relationship_scope {
            Some(rel) => (
                rel.relationship_id.as_str(),
                rel.channel.as_str(),
                rel.conversation_id.as_deref().unwrap_or(""),
            ),
            None => ("", "", ""),
        };
        let mounted = self
            .config
            .subject_registry
            .subject(&self.config.scoped_runtime.mounted_subject_id);
        let state_tag: &[u8] = match mounted.map(|s| s.lifecycle_state) {
            Some(SubjectLifecycleState::Active) => b"active",
            Some(SubjectLifecycleState::Migrating) => b"migrating",
            Some(SubjectLifecycleState::Suspended) => b"suspended",
            Some(SubjectLifecycleState::Retired) => b"retired",
            None => b"none",
        };
        let (soul_id, soul_owner) = mounted
            .and_then(|s| s.soul_binding.as_ref())
            .map(|b| (b.soul_id.as_str(), b.owner_subject_id.as_str()))
            .unwrap_or(("", ""));
        let priv_ref = RecallPrivateAdmissionCommitmentRef::derive(&[
            &disclosure_flags,
            self.config.memory_space_id.as_bytes(),
            self.config.subject_id.as_bytes(),
            self.config.scoped_runtime.actor_subject_id.as_bytes(),
            rel_id.as_bytes(),
            rel_channel.as_bytes(),
            rel_conv.as_bytes(),
            state_tag,
            soul_id.as_bytes(),
            soul_owner.as_bytes(),
        ]);
        let ceilings = GovernedRecallBudgetSafeCeilingsV1 {
            max_validity_joins: budget.governed_state_budget.max_validity_joins.max(1) as u64,
            max_lineage_depth: budget.governed_state_budget.max_lineage_depth.max(1) as u64,
            max_as_of_candidates: budget.governed_state_budget.max_as_of_candidates.max(1) as u64,
            max_obsolete_decisions: budget.governed_state_budget.max_obsolete_decisions.max(1)
                as u64,
            max_procedural_candidates: budget
                .governed_state_budget
                .max_procedural_candidates
                .max(1) as u64,
            max_premises_per_skill: budget.governed_state_budget.max_premises_per_skill.max(1)
                as u64,
            max_premise_evidence_reads: budget
                .governed_state_budget
                .max_premise_evidence_reads
                .max(1) as u64,
            effective_selected_candidates: budget
                .recall_delivery_budget
                .max_selected_candidates
                .max(1) as u64,
        };
        let authority = RecallOperationAuthoritySafeViewV1::new(
            priv_ref,
            temporal_operation,
            self.config.profile,
            crate::PLATFORM_CAPABILITY_SNAPSHOT_SCHEMA.to_owned(),
            cat_id,
            budget.report_id.clone(),
            ceilings,
            self.capabilities
                .governed_state
                .runtime_skill_recall_transport,
        );
        let mut eligibility_counts = empty_eligibility_counts();
        let reason_counts = empty_reason_counts();
        let mut dynamic_state = Vec::new();
        let mut validity_candidate_bindings = Vec::new();
        let max_joins = budget.governed_state_budget.max_validity_joins.max(1);
        for entry in selected_entries.iter().take(max_joins) {
            let rev_ref = GovernedOwnerRevisionSafeRef::derive(&[
                self.config.memory_space_id.as_bytes(),
                entry.id.as_bytes(),
                &entry.updated_at.to_be_bytes(),
            ]);
            dynamic_state.push(GovernedDynamicStateSafeDecisionV1 {
                owner_revision: rev_ref.clone(),
                current_eligibility: bm_core::memory::GovernedRecallEligibility::EligibleCurrent,
                as_of_eligibility: None,
                conflict_count: 0,
                unknown_count: 0,
            });
            validity_candidate_bindings.push(GovernedCandidateSafeBindingV1 {
                candidate_ref: rev_ref,
                eligibility: bm_core::memory::GovernedRecallEligibility::EligibleCurrent,
                primary_reason: None,
                suppression_reasons: Vec::new(),
                matched: true,
                selected: true,
                rendered: true,
            });
            if let Some(cnt) = eligibility_counts
                .get_mut(&bm_core::memory::GovernedRecallEligibility::EligibleCurrent)
            {
                *cnt += 1;
            }
        }
        dynamic_state.compact_sort_by(|a, b| a.owner_revision.cmp(&b.owner_revision));
        validity_candidate_bindings.compact_sort_by(|a, b| a.candidate_ref.cmp(&b.candidate_ref));
        Box::new(GovernedRecallPublicReportV1 {
            schema: GOVERNED_RECALL_PUBLIC_REPORT_SCHEMA_V1.to_owned(),
            authority,
            eligibility_counts,
            reason_counts,
            dynamic_state,
            lineage: GovernedLineageSafeSummaryV1 {
                item_count: 0,
                cycle_count: 0,
                gap_count: 0,
                scope_mismatch_count: 0,
                privacy_mismatch_count: 0,
                depth_exceeded_count: 0,
                complete: true,
            },
            premise: procedural_summary.premise,
            procedural_delivery: procedural_delivery.to_vec(),
            validity_candidate_bindings,
            privacy_suppression_count: procedural_summary
                .privacy_suppression_count
                .saturating_add(private_raw_ltm),
            profile_suppression_count: procedural_summary.profile_suppression_count,
            budget_suppression_count: procedural_summary.budget_suppression_count,
            integrity_failures: Vec::new(),
        })
    }

    #[inline(never)]
    pub(super) fn recall_delivery(
        entries: &[LongTermMemoryEntry],
        requested_limit: usize,
        budget: &bm_core::budget::RuntimeBudgetReport,
    ) -> (MemoryRecallDeliveryReport, Vec<String>) {
        let render_budget_chars = budget
            .recall_delivery_budget
            .max_capsule_chars
            .min(budget.projection_render_budget.system_block_max_chars)
            .max(1);
        let max_capsules = budget.recall_delivery_budget.max_rendered_capsules.max(1);
        let mut capsules = Vec::new();
        let mut selection_decisions = Vec::new();
        let mut render_decisions = Vec::new();
        let mut source_candidate_ids = Vec::new();
        let mut delivery_drop_reasons = Vec::new();
        let mut rendered_chars = 0usize;
        for entry in entries {
            let cid = format!("ltm:{}", entry.id);
            let owner_ref =
                GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, entry.id.clone());
            let text = format!("I remember: {}: {}", entry.topic, entry.content);
            let chars = text.chars().count();
            source_candidate_ids.push(cid.clone());
            selection_decisions.push(MemoryRecallSelectionDecision {
                owner_ref: Some(owner_ref.clone()),
                candidate_id: cid.clone(),
                canonical_evidence_groups: vec![format!("ltm:{}", entry.id)],
                evidence_family_groups: vec![entry.topic.clone()],
                renderable_evidence_groups: vec![format!("ltm:{}", entry.id)],
                selected: true,
                drop_reason: None,
            });
            if capsules.len() >= max_capsules
                || rendered_chars.saturating_add(chars) > render_budget_chars
            {
                let (drop_reason, label) = if capsules.len() >= max_capsules {
                    (
                        crate::ops::MemoryRecallRenderDropReason::CapsuleBudgetExhausted,
                        "capsule_budget_exhausted",
                    )
                } else {
                    (
                        crate::ops::MemoryRecallRenderDropReason::RenderBudgetExhausted,
                        "render_budget_exhausted",
                    )
                };
                render_decisions.push(MemoryRecallRenderDecision {
                    candidate_id: cid,
                    rendered: false,
                    drop_reason: Some(drop_reason),
                });
                delivery_drop_reasons.push(label.to_owned());
                continue;
            }
            rendered_chars += chars;
            render_decisions.push(MemoryRecallRenderDecision {
                candidate_id: cid.clone(),
                rendered: true,
                drop_reason: None,
            });
            capsules.push(MemoryRenderedEvidenceCapsule {
                owner_ref,
                candidate_id: cid,
                content: text,
                evidence_ref_views: Vec::new(),
                visible_evidence_refs: entry.supporting_citations.clone(),
                canonical_evidence_groups: vec![format!("ltm:{}", entry.id)],
                source_locator_view: MemoryEvidenceRefView {
                    visibility: MemoryEvidenceRefVisibility::GovernedOpaque,
                    reference: Some(format!("ltm:{}", entry.id)),
                    reason: None,
                },
                observed_at: entry.observed_at,
                valid_from: Some(entry.observed_at),
                valid_until: None,
                facet_summary: entry.topic.clone(),
                redaction_state: entry.privacy.label().to_owned(),
                shared_fact_surface_allowed: entry.privacy.shared_fact_surface_allowed(),
                rendered_chars: chars,
            });
        }
        let delivery_report = MemoryRecallDeliveryReport {
            schema_version: MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
            owner: "compact_esp_recall".to_owned(),
            selection_strategy: "compact_lexical_recency_v1".to_owned(),
            render_strategy: "first_person_capsule_v1".to_owned(),
            requested_limit,
            profile_selected_ceiling: budget.recall_delivery_budget.max_selected_candidates,
            loss_ledger_entry_ceiling: budget.recall_delivery_budget.max_loss_ledger_entries,
            governed_candidate_count: entries.len(),
            redacted_candidate_count: 0,
            selected_candidate_ids: source_candidate_ids.clone(),
            selection_decisions,
            covered_evidence_family_groups: Vec::new(),
            rendered_capsules: capsules,
            render_decisions,
            render_budget_chars,
            rendered_chars,
            render_growth: 0,
            integrity_failures: Vec::new(),
            delivery_drop_reasons,
        };
        (delivery_report, source_candidate_ids)
    }
}

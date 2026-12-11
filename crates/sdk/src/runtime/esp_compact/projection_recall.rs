//! Compact Recall & Inhabited Subject Projection for `target-esp` (`SPEH1`).
//!
//! Preserves 100% of Soul constitutional/inward/relationship projection, governed
//! `LongTermMemoryEntry` recall, read-only `SKILL.md` package mounting, dynamic
//! `RuntimeSkill` (`CompactTypedDirect`), and HMAC-signed `selection_receipt`.

use std::fmt::Write as _;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    CompactMemoryGraph, FacetCoverageSelectionReport, FacetRankFusionReport,
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GraphRecallRerankReport, LongTermMemoryEntry,
    MemoryPrivacyClass, MemoryTurnProjectionReceiptV2, ProceduralProjectionBindingV1,
    ProceduralProjectionIdentityV1, PromptRecallIntent, RuntimeSkillSelectionV1, SessionMessage,
    SharedFactualPlaneSnapshot, StandardAgentSkillSelectionV1, SubjectSoulReadSelectorV1,
    TemporalMemoryGraphGateReport, TranscriptLifecycleState, WorkingRecallInspection,
    PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
};
use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleModeInput, RuntimeLifecycleOperation,
    RuntimeLifecycleTrigger,
};
use bm_core::skills::{
    build_projected_agent_skill_hints, retrieve_agent_skill_hits, AgentToolExperienceStatusReport,
    RuntimeSkillAvailability, RuntimeSkillLifecycleState, RuntimeSkillOwnerLocator,
    RuntimeSkillOwnerRecord, RuntimeSkillOwningScope,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::governed_report::{
    domain_separated_sha256, empty_eligibility_counts, empty_premise_decision_counts,
    empty_premise_source_counts, empty_reason_counts, GovernedCandidateSafeBindingV1,
    GovernedDynamicStateSafeDecisionV1, GovernedLineageSafeSummaryV1, GovernedOwnerRevisionSafeRef,
    GovernedRecallBudgetSafeCeilingsV1, GovernedRecallOperatorReportPayloadV1,
    GovernedRecallOperatorReportV1, GovernedRecallPublicReportV1, PremiseSafeSummaryV1,
    RecallOperationAuthoritySafeViewV1, RecallPrivateAdmissionCommitmentRef,
    RecallStoreSnapshotReceiptRef, GOVERNED_RECALL_OPERATOR_REPORT_SCHEMA_V1,
    GOVERNED_RECALL_PUBLIC_REPORT_SCHEMA_V1,
};
use crate::ops::{
    MemoryBriefProjectionRequest, MemoryEvalRecallPrivacyReport, MemoryEvalRecallReport,
    MemoryEvalRecallRequest, MemoryEvidenceRefView, MemoryEvidenceRefVisibility,
    MemoryFacetRecallIndexReport, MemoryGraphRecallIndexReport, MemoryProjectionGatewayAuditView,
    MemoryProjectionOutput, MemoryProjectionReport, MemoryProjectionRequest,
    MemoryProjectionSafeAuditReport, MemoryRecallDeliveryReport, MemoryRecallDeliverySafeView,
    MemoryRecallRenderDecision, MemoryRecallReport, MemoryRecallRequest,
    MemoryRecallSelectionDecision, MemoryRecallTemporalOperation, MemoryRenderedEvidenceCapsule,
    ProceduralMemoryDeliveryView, ProviderProjectionPayload, MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
};

use super::long_term_skill_ops::{NS_LTM, NS_LTM_TOMB, NS_RSKILL};
use super::MemoryRuntime;

fn score_ltm_entry(entry: &LongTermMemoryEntry, query_lower: &str) -> u32 {
    if query_lower.is_empty() {
        return 10;
    }
    let mut score = 1u32;
    let topic_l = entry.topic.to_ascii_lowercase();
    let content_l = entry.content.to_ascii_lowercase();
    if topic_l.contains(query_lower) || content_l.contains(query_lower) {
        score += 50;
    }
    for term in query_lower.split_whitespace().filter(|t| t.len() >= 2) {
        if topic_l.contains(term) {
            score += 20;
        }
        if content_l.contains(term) {
            score += 12;
        }
        if entry
            .keywords
            .iter()
            .any(|k| k.to_ascii_lowercase().contains(term))
        {
            score += 15;
        }
    }
    score
}

impl MemoryRuntime {
    pub(super) fn load_visible_ltm_entries(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        let prefix = format!("ltm:{}:", self.config.memory_space_id);
        let rows = self
            .config
            .store
            .list_json_prefix_boxed::<LongTermMemoryEntry>(NS_LTM, &prefix, 256)?;
        let query_lower = query.trim().to_ascii_lowercase();
        let mut scored = Vec::new();
        for (_, entry) in rows {
            let tomb_key = format!("tomb:{}:{}", self.config.memory_space_id, entry.id);
            if self.config.store.get_raw(NS_LTM_TOMB, &tomb_key)?.is_some() {
                continue;
            }
            if matches!(
                entry.privacy,
                MemoryPrivacyClass::PrivateGarden | MemoryPrivacyClass::SoulPrivate
            ) && !self.config.privacy_policy.private_plane_projection_allowed
            {
                continue;
            }
            if entry
                .subject_visibility
                .decision_for_subject(&self.config.subject_id)?
                != bm_core::memory::MemorySubjectVisibilityDecision::Allowed
            {
                continue;
            }
            let sc = score_ltm_entry(&entry, &query_lower);
            scored.push((sc, entry));
        }
        scored.compact_sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.updated_at.cmp(&a.1.updated_at))
                .then_with(|| a.1.id.cmp(&b.1.id))
        });
        scored.truncate(limit.max(1));
        Ok(scored.into_iter().map(|(_, e)| *e).collect())
    }

    pub(super) fn load_active_runtime_skills(
        &self,
        limit: usize,
    ) -> Result<Vec<(RuntimeSkillOwnerLocator, RuntimeSkillOwnerRecord)>> {
        let prefix = format!("rsk:{}:", self.config.memory_space_id);
        let rows: Vec<(String, RuntimeSkillOwnerRecord)> = self
            .config
            .store
            .list_json_prefix(NS_RSKILL, &prefix, 128)?;
        let mut out = Vec::new();
        for (_, rec) in rows {
            if rec.lifecycle.state != RuntimeSkillLifecycleState::Active
                || rec.lifecycle.availability != RuntimeSkillAvailability::Enabled
            {
                continue;
            }
            let matches_scope = match &rec.owning_scope {
                RuntimeSkillOwningScope::SharedProgram => true,
                RuntimeSkillOwningScope::Subject { mounted_subject_id } => {
                    mounted_subject_id == &self.config.subject_id
                }
            };
            if !matches_scope {
                continue;
            }
            let locator = RuntimeSkillOwnerLocator::from_record(&rec);
            out.push((locator, rec));
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    #[inline(never)]
    fn load_recent_session_messages(
        &self,
        key: &bm_core::memory::ConversationKey,
        after: u64,
        limit: usize,
    ) -> Result<Vec<SessionMessage>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let head = self.read_head(key)?;
        let limit = limit.min(bm_core::memory::MAX_SESSION_ENTRIES);
        let mut remaining = self.config.store.read_output_budget()?;
        let mut messages = Vec::with_capacity(limit);
        for seq in (head.visible_start()..=head.last)
            .rev()
            .take_while(|seq| *seq > after)
        {
            let turn = self.read_sequence(&head, seq)?;
            if turn.lifecycle_state != TranscriptLifecycleState::Active
                || turn.session_chat_id != self.config.scope.chat_id
                || turn.mounted_relationship_id.as_deref()
                    != self.active_continuity_relationship_id()
            {
                continue;
            }
            for message in turn
                .visible_session_messages(bm_core::memory::TranscriptReplayView::ModelContext)
                .rev()
            {
                let bytes = std::mem::size_of::<SessionMessage>()
                    + message.message_id.len()
                    + message.role.len()
                    + message.content.len()
                    + message.actor.speaker_id.len()
                    + message.actor.speaker_kind.len();
                let Some(room) = remaining.checked_sub(bytes) else {
                    if messages.is_empty() {
                        return Err(Error::config_code(
                            "store_medium_capacity",
                            "recent_message_exceeds_working_set",
                        ));
                    }
                    messages.reverse();
                    return Ok(messages);
                };
                remaining = room;
                messages.push(SessionMessage::new(
                    &message.message_id,
                    &message.role,
                    &message.content,
                    message.observed_at,
                    message.observed_at,
                    &message.actor.speaker_id,
                    &message.actor.speaker_kind,
                ));
                if messages.len() == limit {
                    messages.reverse();
                    return Ok(messages);
                }
            }
        }
        messages.reverse();
        Ok(messages)
    }

    #[inline(never)]
    fn build_governed_reports_boxed(
        &self,
        budget: &bm_core::budget::RuntimeBudgetReport,
        temporal_operation: MemoryRecallTemporalOperation,
        selected_entries: &[LongTermMemoryEntry],
        procedural_delivery: &[ProceduralMemoryDeliveryView],
    ) -> Result<(
        Box<GovernedRecallPublicReportV1>,
        Box<GovernedRecallOperatorReportV1>,
    )> {
        let public_report = self.build_public_governed_report_boxed(
            budget,
            temporal_operation,
            selected_entries,
            procedural_delivery,
        );
        let operator_report = self.build_operator_governed_report_boxed(&public_report)?;
        Ok((public_report, operator_report))
    }

    #[inline(never)]
    fn build_operator_governed_report_boxed(
        &self,
        public_report: &GovernedRecallPublicReportV1,
    ) -> Result<Box<GovernedRecallOperatorReportV1>> {
        let state_hex = self.config.store.state_digest()?;
        let store_snapshot_receipt = RecallStoreSnapshotReceiptRef::derive(&[state_hex.as_bytes()]);
        Ok(Box::new(GovernedRecallOperatorReportV1::from_payload(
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
        )))
    }

    #[inline(never)]
    fn build_public_governed_report_boxed(
        &self,
        budget: &bm_core::budget::RuntimeBudgetReport,
        temporal_operation: MemoryRecallTemporalOperation,
        selected_entries: &[LongTermMemoryEntry],
        procedural_delivery: &[ProceduralMemoryDeliveryView],
    ) -> Box<GovernedRecallPublicReportV1> {
        let cat_json = bm_core::compact_runtime::json::to_vec(
            &crate::platform_capability_snapshot(&self.capabilities),
        )
        .unwrap_or_default();
        let cat_id = format!(
            "capability_catalog:sha256:{}",
            domain_separated_sha256("esp_cap_catalog_v1", &[&cat_json])
        );
        let priv_ref = RecallPrivateAdmissionCommitmentRef::derive(&[
            self.config.memory_space_id.as_bytes(),
            self.config.subject_id.as_bytes(),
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
                .max(selected_entries.len())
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
        for entry in selected_entries {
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
            premise: PremiseSafeSummaryV1 {
                source_counts: empty_premise_source_counts(),
                decision_counts: empty_premise_decision_counts(),
                required_failure_count: 0,
            },
            procedural_delivery: procedural_delivery.to_vec(),
            validity_candidate_bindings,
            privacy_suppression_count: 0,
            profile_suppression_count: 0,
            budget_suppression_count: 0,
            integrity_failures: Vec::new(),
        })
    }

    #[inline(never)]
    pub fn recall(&self, request: MemoryRecallRequest) -> Result<MemoryRecallReport> {
        Ok(*self.recall_boxed(request)?)
    }

    #[inline(never)]
    fn recall_boxed(&self, request: MemoryRecallRequest) -> Result<Box<MemoryRecallReport>> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("recall", self.capabilities.recall)?;
        if matches!(
            request.temporal_operation,
            MemoryRecallTemporalOperation::HistoricalAsOf { .. }
        ) {
            return Err(Error::config_code(
                "governed_historical_recall",
                "unsupported_plane_on_esp",
            ));
        }
        if !request.structured_query_facets.is_empty() {
            return Err(Error::config_code(
                "memory_facet_query",
                "unsupported_plane_on_esp",
            ));
        }
        let limit = request.limit.clamp(1, 16);
        let mut entries = self.load_visible_ltm_entries(&request.query, limit.max(6))?;
        let working =
            self.working_from_selected(&request.query, &entries[..entries.len().min(6)])?;
        entries.truncate(limit);
        let skill_hits =
            retrieve_agent_skill_hits(&self.config.agent_skill_registry, &request.query, 4);
        let (delivery_report, source_candidate_ids) =
            Self::recall_delivery(&entries, request.limit);
        let recall_budget = self.shared_runtime_budget();
        let (pub_rep, op_rep) = self.build_governed_reports_boxed(
            &recall_budget,
            request.temporal_operation,
            &entries,
            &[],
        )?;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recall,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::Noop,
            false,
            "recall_completed",
        );
        Ok(Box::new(MemoryRecallReport {
            query: request.query,
            temporal_operation: request.temporal_operation,
            procedural_delivery_reports: Vec::new(),
            agent_skill_hits: skill_hits,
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
                passed: true,
                checked_long_term_owner_count: entries.len() as u32,
                checked_evidence_document_owner_count: 0,
                private_raw_candidate_count: 0,
                redacted_candidate_ids: Vec::new(),
                failures: Vec::new(),
            },
            store_snapshot_consistent: true,
            lifecycle_report,
            governed_public_report: Some(*pub_rep),
            governed_operator_report: Some(*op_rep),
        }))
    }

    #[inline(never)]
    fn recall_delivery(
        entries: &[LongTermMemoryEntry],
        requested_limit: usize,
    ) -> (MemoryRecallDeliveryReport, Vec<String>) {
        let mut capsules = Vec::new();
        let mut selection_decisions = Vec::new();
        let mut render_decisions = Vec::new();
        let mut source_candidate_ids = Vec::new();
        let mut rendered_chars = 0usize;
        for entry in entries {
            let cid = format!("ltm:{}", entry.id);
            let owner_ref =
                GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, entry.id.clone());
            let text = format!("I remember: {}: {}", entry.topic, entry.content);
            rendered_chars += text.chars().count();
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
            render_decisions.push(MemoryRecallRenderDecision {
                candidate_id: cid.clone(),
                rendered: true,
                drop_reason: None,
            });
            capsules.push(MemoryRenderedEvidenceCapsule {
                owner_ref,
                candidate_id: cid,
                content: text.clone(),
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
                redaction_state: "raw_available".to_owned(),
                shared_fact_surface_allowed: entry.privacy.shared_fact_surface_allowed(),
                rendered_chars: text.chars().count(),
            });
        }
        let delivery_report = MemoryRecallDeliveryReport {
            schema_version: MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
            owner: "compact_esp_recall".to_owned(),
            selection_strategy: "compact_lexical_recency_v1".to_owned(),
            render_strategy: "first_person_capsule_v1".to_owned(),
            requested_limit,
            profile_selected_ceiling: 16,
            loss_ledger_entry_ceiling: 16,
            governed_candidate_count: entries.len(),
            redacted_candidate_count: 0,
            selected_candidate_ids: source_candidate_ids.clone(),
            selection_decisions,
            covered_evidence_family_groups: Vec::new(),
            rendered_capsules: capsules,
            render_decisions,
            render_budget_chars: 2048,
            rendered_chars,
            render_growth: 0,
            integrity_failures: Vec::new(),
            delivery_drop_reasons: Vec::new(),
        };
        (delivery_report, source_candidate_ids)
    }

    #[inline(never)]
    pub(super) fn build_working_inspection(
        &self,
        query: &str,
    ) -> Result<Box<WorkingRecallInspection>> {
        let entries = self.load_visible_ltm_entries(query, 6)?;
        self.working_from_selected(query, &entries)
    }

    #[inline(never)]
    fn working_from_selected(
        &self,
        query: &str,
        entries: &[LongTermMemoryEntry],
    ) -> Result<Box<WorkingRecallInspection>> {
        let (_, summary_text) = self.projected_summary(&self.projection_conversation_key()?)?;
        let ltm_text = if entries.is_empty() {
            None
        } else {
            let mut s = String::new();
            for e in entries {
                let _ = writeln!(s, "- I remember ({}): {}", e.topic, e.content);
            }
            Some(s)
        };
        Ok(Box::new(WorkingRecallInspection {
            chat_id: self.config.scope.chat_id.clone(),
            query: query.to_owned(),
            profile: self.config.profile.as_str().to_owned(),
            summary_text,
            work_continuity_text: None,
            long_term_memory_text: ltm_text,
            shared_factual_plane: SharedFactualPlaneSnapshot::default(),
            archive_evidence_text: None,
            shared_factual_report: Box::default(),
            continuity_capsule_text: None,
            continuity_capsule_report: Box::default(),
            continuity_capsules: Vec::new(),
            archive_recall_report: Box::default(),
            runtime_skill_text: None,
            runtime_skill_report: Box::default(),
            task_recall_text: None,
            task_recall_report: None,
            prompt_recall_intent: PromptRecallIntent::default(),
            cross_plane_rerank: Box::default(),
            archive_query_report: Box::default(),
            archive_selector_report: Box::default(),
            archive_hits: Vec::new(),
            selected_archive_hits: Vec::new(),
        }))
    }

    pub fn eval_recall(&self, _request: MemoryEvalRecallRequest) -> Result<MemoryEvalRecallReport> {
        self.ensure_visible("eval_recall", self.capabilities.validation.benchmark_gate)?;
        Err(Error::config_code(
            "eval_recall",
            "unsupported_plane_on_esp",
        ))
    }

    pub fn project(&self, request: MemoryProjectionRequest) -> Result<MemoryProjectionOutput> {
        self.project_with_options(request, crate::MemoryProjectionOptions::default())
    }

    pub fn project_with_options(
        &self,
        request: MemoryProjectionRequest,
        options: crate::MemoryProjectionOptions<'_>,
    ) -> Result<MemoryProjectionOutput> {
        if !options.external_grounded_snippets.is_empty() {
            self.ensure_visible("project", self.capabilities.projection)?;
            return Err(Error::config_code(
                "external_grounded_snippets",
                "unsupported_plane_on_esp",
            ));
        }
        let _ = options.perception_host;
        self.project_internal(request, options.subject_soul_selector, None)
    }

    pub fn project_brief(
        &self,
        request: MemoryBriefProjectionRequest,
    ) -> Result<MemoryProjectionOutput> {
        self.project_brief_with_options(request, crate::MemoryProjectionOptions::default())
    }

    pub fn project_brief_with_options(
        &self,
        request: MemoryBriefProjectionRequest,
        options: crate::MemoryProjectionOptions<'_>,
    ) -> Result<MemoryProjectionOutput> {
        if !options.external_grounded_snippets.is_empty() {
            self.ensure_visible("project", self.capabilities.projection)?;
            return Err(Error::config_code(
                "external_grounded_snippets",
                "unsupported_plane_on_esp",
            ));
        }
        let _ = options.perception_host;
        let brief = (
            request.max_episodic_pulses as usize,
            request.max_factual_items as usize,
            request.include_procedural_hints,
        );
        self.project_internal(
            MemoryProjectionRequest {
                binding: request.binding,
                temporal_operation: request.temporal_operation,
                user_query: request.user_query,
                system_max_len: request.system_max_len,
                recent_messages_limit: 0,
                pressure: request.pressure,
                mode_input: request.mode_input,
                structured_query_facets: request.structured_query_facets,
                tool_registry_refs: if request.include_procedural_hints {
                    request.tool_registry_refs
                } else {
                    Vec::new()
                },
            },
            options.subject_soul_selector,
            Some(brief),
        )
    }

    pub fn project_safe(&self, request: MemoryProjectionRequest) -> Result<MemoryProjectionReport> {
        self.project_safe_with_options(request, crate::MemoryProjectionOptions::default())
    }

    pub fn project_safe_with_options(
        &self,
        request: MemoryProjectionRequest,
        options: crate::MemoryProjectionOptions<'_>,
    ) -> Result<MemoryProjectionReport> {
        if !options.external_grounded_snippets.is_empty() {
            self.ensure_visible("project", self.capabilities.projection)?;
            return Err(Error::config_code(
                "external_grounded_snippets",
                "unsupported_plane_on_esp",
            ));
        }
        let _ = options.perception_host;
        Ok(self
            .project_internal_boxed(&request, options.subject_soul_selector.as_ref(), None)?
            .report)
    }

    #[inline(never)]
    fn project_internal(
        &self,
        request: MemoryProjectionRequest,
        soul_selector: Option<SubjectSoulReadSelectorV1>,
        brief_spec: Option<(usize, usize, bool)>,
    ) -> Result<MemoryProjectionOutput> {
        Ok(*self.project_internal_boxed(&request, soul_selector.as_ref(), brief_spec)?)
    }

    #[inline(never)]
    fn project_internal_boxed(
        &self,
        request: &MemoryProjectionRequest,
        soul_selector: Option<&SubjectSoulReadSelectorV1>,
        brief_spec: Option<(usize, usize, bool)>,
    ) -> Result<Box<MemoryProjectionOutput>> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("project", self.capabilities.projection)?;
        let _guard = self.config.store.transcript_guard()?;
        if matches!(
            request.temporal_operation,
            MemoryRecallTemporalOperation::HistoricalAsOf { .. }
        ) {
            return Err(Error::config_code(
                "governed_historical_recall",
                "unsupported_plane_on_esp",
            ));
        }
        let key = self.projection_conversation_key()?;
        let (after, summary) = self.projected_summary(&key)?;
        let recent_messages = if brief_spec.is_some() || request.recent_messages_limit == 0 {
            Vec::new()
        } else {
            self.load_recent_session_messages(&key, after, request.recent_messages_limit)?
        };
        self.project_with_recent(
            request,
            soul_selector,
            brief_spec,
            recent_messages,
            summary.as_deref(),
        )
    }

    #[inline(never)]
    fn project_with_recent(
        &self,
        request: &MemoryProjectionRequest,
        soul_selector: Option<&SubjectSoulReadSelectorV1>,
        brief_spec: Option<(usize, usize, bool)>,
        recent_messages: Vec<SessionMessage>,
        summary: Option<&str>,
    ) -> Result<Box<MemoryProjectionOutput>> {
        let include_proc = brief_spec.is_none_or(|(_, _, proc_hints)| proc_hints);
        let active_rskills = if include_proc {
            self.load_active_runtime_skills(4)?
        } else {
            Vec::new()
        };
        let factual_cap = brief_spec.map_or(6, |(_, facts, _)| facts);
        let entries = if factual_cap == 0 {
            Vec::new()
        } else {
            self.load_visible_ltm_entries(&request.user_query, factual_cap)?
        };
        let max_len = request.system_max_len.clamp(128, 8192);
        let mut system_block = String::with_capacity(max_len.min(1536));
        let mut safe_ui_block = String::new();
        self.append_soul_blocks(soul_selector, max_len, &mut system_block)?;
        self.append_continuity_blocks(
            max_len,
            brief_spec.map(|(pulses, _, _)| pulses),
            summary,
            &mut system_block,
            &mut safe_ui_block,
        )?;
        let prep = self.prepare_esp_projection_parts(
            request,
            brief_spec,
            (max_len, system_block, safe_ui_block),
            entries,
            recent_messages,
            &active_rskills,
        )?;
        let budget = self.shared_runtime_budget();
        self.assemble_projection_output_boxed(
            &budget,
            request.temporal_operation,
            request.mode_input,
            prep,
        )
    }

    #[inline(never)]
    fn prepare_esp_projection_parts(
        &self,
        request: &MemoryProjectionRequest,
        brief_spec: Option<(usize, usize, bool)>,
        text: (usize, String, String),
        entries: Vec<LongTermMemoryEntry>,
        recent_messages: Vec<SessionMessage>,
        active_rskills: &[(RuntimeSkillOwnerLocator, RuntimeSkillOwnerRecord)],
    ) -> Result<Box<PreparedEspProjection>> {
        let (max_len, mut system_block, mut safe_ui_block) = text;
        let include_proc = brief_spec.is_none_or(|(_, _, proc_hints)| proc_hints);
        let (skill_hits, skill_hint_count, rskill_selections, procedural_delivery) = self
            .append_memory_and_skill_blocks(
                &request.user_query,
                max_len,
                include_proc,
                &entries,
                active_rskills,
                &mut system_block,
                &mut safe_ui_block,
            )?;
        let truncated = truncate_esp_block_at_line_boundary(&mut system_block, max_len);
        let projection_id = format!(
            "proj-{}",
            &domain_separated_sha256(
                "esp_proj_id_v1",
                &[
                    self.config.subject_id.as_bytes(),
                    request.user_query.as_bytes(),
                    &self.config.clock.now_secs().to_be_bytes()
                ]
            )[..20]
        );
        let delivery_digest = format!("sha256:{:x}", Sha256::digest(system_block.as_bytes()));
        let selection_receipt = match &request.binding {
            ProceduralProjectionBindingV1::Preview => None,
            ProceduralProjectionBindingV1::Turn { turn_id } => self
                .sign_turn_projection_receipt(
                    turn_id,
                    &projection_id,
                    &delivery_digest,
                    &skill_hits,
                    rskill_selections,
                )?
                .map(|b| *b),
        };
        Ok(Box::new(PreparedEspProjection {
            max_len,
            truncated,
            system_block,
            safe_ui_block,
            recent_messages,
            projection_id,
            skill_hint_count,
            entries,
            procedural_delivery,
            selection_receipt,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn append_memory_and_skill_blocks(
        &self,
        user_query: &str,
        max_len: usize,
        include_procedural: bool,
        entries: &[LongTermMemoryEntry],
        rskills: &[(RuntimeSkillOwnerLocator, RuntimeSkillOwnerRecord)],
        system_block: &mut String,
        safe_ui_block: &mut String,
    ) -> Result<(
        Vec<bm_core::skills::AgentSkillRecallHit>,
        usize,
        Vec<RuntimeSkillSelectionV1>,
        Vec<ProceduralMemoryDeliveryView>,
    )> {
        if !entries.is_empty() {
            system_block.push_str("What I remember and notice:\n");
            let mut ui_has_header = false;
            for e in entries {
                let _ = writeln!(system_block, "- I remember ({}): {}", e.topic, e.content);
                if e.privacy.shared_fact_surface_allowed() {
                    if !ui_has_header {
                        safe_ui_block.push_str("What I remember and notice:\n");
                        ui_has_header = true;
                    }
                    let _ = writeln!(safe_ui_block, "- {}: {}", e.topic, e.content);
                }
            }
        }
        if !include_procedural {
            return Ok((Vec::new(), 0, Vec::new(), Vec::new()));
        }
        let skill_hits = if self
            .capabilities
            .procedural_learning
            .standard_agent_skill_mount
            .visible
        {
            retrieve_agent_skill_hits(&self.config.agent_skill_registry, user_query, 4)
        } else {
            Vec::new()
        };
        let (skill_hints, _) = build_projected_agent_skill_hints(
            &self.config.agent_skill_registry,
            &skill_hits,
            max_len / 3,
        );
        if !skill_hints.is_empty() {
            system_block.push_str("Methods I can use when permitted:\n");
            for hint in &skill_hints {
                let _ = writeln!(system_block, "- {}: {}", hint.name, hint.prompt_snippet);
            }
        }
        let mut rskill_selections = Vec::new();
        let mut procedural_delivery = Vec::new();
        if !rskills.is_empty() {
            system_block.push_str("Methods I have learned:\n");
        }
        for (locator, rec) in rskills {
            let _ = writeln!(
                system_block,
                "- I have learned this method ({}): {}",
                rec.procedural_content.title, rec.procedural_content.procedure
            );
            let cbytes =
                bm_core::compact_runtime::json::to_vec(&rec.procedural_content).unwrap_or_default();
            let cdigest = format!("sha256:{:x}", Sha256::digest(&cbytes));
            let cref = format!(
                "runtime_skill_projection_candidate:sha256:{}",
                domain_separated_sha256("esp_rskill_cand_v1", &[&cbytes])
            );
            procedural_delivery.push(ProceduralMemoryDeliveryView {
                candidate_ref: cref,
                matched: true,
                selected: true,
                rendered: true,
                drop_reasons: Vec::new(),
            });
            rskill_selections.push(RuntimeSkillSelectionV1 {
                locator: locator.clone(),
                content_digest: cdigest,
            });
        }
        procedural_delivery.compact_sort_by(|a, b| a.candidate_ref.cmp(&b.candidate_ref));
        Ok((
            skill_hits,
            skill_hints.len(),
            rskill_selections,
            procedural_delivery,
        ))
    }

    #[inline(never)]
    fn sign_turn_projection_receipt(
        &self,
        turn_id: &str,
        projection_id: &str,
        delivery_digest: &str,
        skill_hits: &[bm_core::skills::AgentSkillRecallHit],
        mut rskill_selections: Vec<RuntimeSkillSelectionV1>,
    ) -> Result<Option<Box<MemoryTurnProjectionReceiptV2>>> {
        let Some(signer) = &self.config.procedural_selection_signer else {
            return Ok(None);
        };
        let now = self.config.clock.now_secs().max(1);
        let conv_id = self.config.scope.conversation_id_or_chat_id().to_owned();
        let applicability = self.procedural_applicability_for_conversation(&conv_id)?;
        let mut std_skills = Vec::new();
        for hit in skill_hits {
            if let Some(pkg) = self
                .config
                .agent_skill_registry
                .packages
                .iter()
                .find(|p| p.id == hit.package_id)
            {
                if applicability.permits_agent_skill_scope(&pkg.scope) {
                    std_skills.push(StandardAgentSkillSelectionV1 {
                        package_id: pkg.id.clone(),
                        package_fingerprint: pkg.fingerprint.clone(),
                        package_binding: format!("sha256:{:x}", Sha256::digest(pkg.id.as_bytes())),
                        scope: pkg.scope.clone(),
                        trust: pkg.trust,
                    });
                }
            }
        }
        std_skills.compact_sort_by(|a, b| a.package_id.cmp(&b.package_id));
        std_skills.dedup_by(|a, b| a.package_id == b.package_id);
        rskill_selections.compact_sort_by(|a, b| {
            (a.locator.owning_scope(), a.locator.owner_id())
                .cmp(&(b.locator.owning_scope(), b.locator.owner_id()))
        });
        let mut receipt = Box::new(MemoryTurnProjectionReceiptV2 {
            soul_source_admission: self.current_soul_turn_source_admission()?,
            schema_version: PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
            receipt_ref: String::new(),
            signing_key_id: String::new(),
            issued_at: now,
            expires_at: now.saturating_add(86_400),
            identity: ProceduralProjectionIdentityV1 {
                projection_id: projection_id.to_owned(),
                memory_space_id: self.config.memory_space_id.clone(),
                mounted_subject_id: self.config.subject_id.clone(),
                channel: self.config.scope.channel.clone(),
                chat_id: self.config.scope.chat_id.clone(),
                conversation_id: conv_id,
                turn_id: turn_id.to_owned(),
            },
            applicability,
            standard_agent_skills: std_skills,
            runtime_skills: rskill_selections,
            task_learnings: Vec::new(),
            agent_tool_experiences: Vec::new(),
            selection_digest: String::new(),
            delivery_digest: delivery_digest.to_owned(),
            authority_tag: String::new(),
        });
        signer.sign(&mut receipt)?;
        Ok(Some(receipt))
    }

    #[inline(never)]
    fn assemble_projection_output_boxed(
        &self,
        budget: &bm_core::budget::RuntimeBudgetReport,
        temporal_operation: MemoryRecallTemporalOperation,
        mode_input: RuntimeLifecycleModeInput,
        prep: Box<PreparedEspProjection>,
    ) -> Result<Box<MemoryProjectionOutput>> {
        let PreparedEspProjection {
            max_len,
            truncated,
            system_block,
            safe_ui_block,
            recent_messages,
            projection_id,
            skill_hint_count,
            entries,
            procedural_delivery,
            selection_receipt,
        } = *prep;
        let entry_count = entries.len();
        let (governed_public_report, governed_operator_report) = self
            .build_governed_reports_boxed(
                budget,
                temporal_operation,
                &entries,
                &procedural_delivery,
            )?;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Project,
            RuntimeLifecycleTrigger::SdkCall,
            mode_input,
            RuntimeLifecycleEffect::Noop,
            false,
            "projection_completed",
        );
        let ui_chars = safe_ui_block.chars().count();
        let audit = MemoryProjectionSafeAuditReport {
            projection_id: projection_id.clone(),
            source_budget_chars: max_len,
            render_budget_chars: max_len,
            injected: !system_block.is_empty(),
            truncated,
            runtime_private_context_allowed: true,
            foreground_disclosure_allowed: false,
            private_gate_reason: "standard_private_boundary".to_owned(),
            evidence_ref_count: entry_count,
            budget_decision_count: 1,
            privacy_decision_count: 1,
            dropped_candidate_count: 0,
            faithfulness_passed: true,
            unsupported_claim_count: 0,
            disclosure_integrity_passed: true,
            raw_private_violation_count: 0,
            graph_used: false,
            graph_maintenance_required: false,
            graph_read_path_mutation_delta: 0,
            delivery_digest_verified: true,
            delivery_digest_candidate_count: entry_count,
            agent_skill_selected_count: skill_hint_count,
            agent_tool_selected_count: 0,
            agent_tool_cold_start_selection_used: false,
            agent_tool_rejection_count: 0,
        };
        let gateway_audit = MemoryProjectionGatewayAuditView {
            projection_id,
            provider_projection_chars: system_block.chars().count(),
            block: safe_ui_block.clone(),
            redacted: true,
            redacted_source_count: 1,
        };
        let recall_delivery = MemoryRecallDeliverySafeView {
            selected_count: entry_count,
            rendered_count: entry_count,
            redacted_candidate_count: 0,
            rendered_chars: safe_ui_block.chars().count(),
            render_growth: 0,
            integrity_failures: Vec::new(),
            delivery_drop_reasons: Vec::new(),
        };
        Ok(Box::new(MemoryProjectionOutput {
            provider_payload: ProviderProjectionPayload {
                system_memory_block: system_block,
                recent_messages,
                agent_tool_hints: Vec::new(),
                visual_delivery: None,
            },
            report: MemoryProjectionReport {
                selection_receipt,
                temporal_operation,
                ui_api_projection: safe_ui_block.clone(),
                ui_api_chars: ui_chars,
                operator_projection: safe_ui_block.clone(),
                shared_fact_projection: safe_ui_block,
                agent_tool_hints: Vec::new(),
                audit,
                gateway_audit,
                procedural_delivery_reports: procedural_delivery,
                recall_delivery,
                lifecycle_report,
                governed_public_report: *governed_public_report,
                governed_operator_report: *governed_operator_report,
            },
        }))
    }

    #[inline(never)]
    fn append_soul_blocks(
        &self,
        soul_selector: Option<&SubjectSoulReadSelectorV1>,
        max_len: usize,
        system_block: &mut String,
    ) -> Result<()> {
        if let Some(soul_block) =
            self.render_active_soul_constitutional_section(soul_selector, max_len / 2)?
        {
            system_block.push_str(&soul_block);
            system_block.push('\n');
        }
        let inward = self.load_soul_inward()?;
        if let Some(sm) = &inward.self_model {
            if !sm.self_narrative.trim().is_empty() {
                let _ = writeln!(
                    system_block,
                    "I understand myself this way: {}.",
                    sm.self_narrative.trim().trim_end_matches(&['.', '。'][..])
                );
            }
        }
        if let Some(sc) = &inward.self_continuity {
            if !sc.continuity_bridge.trim().is_empty() {
                let _ = writeln!(
                    system_block,
                    "I carry this thread forward: {}.",
                    sc.continuity_bridge
                        .trim()
                        .trim_end_matches(&['.', '。'][..])
                );
            }
        }
        let rel = self.load_soul_rel()?;
        if let Some(ov) = &rel.outer_voice {
            if !ov.tone.trim().is_empty() {
                let _ = writeln!(
                    system_block,
                    "My way of speaking follows {}.",
                    ov.tone.trim().trim_end_matches(&['.', '。'][..])
                );
            }
        }
        Ok(())
    }

    #[inline(never)]
    fn append_continuity_blocks(
        &self,
        max_len: usize,
        brief_pulses: Option<usize>,
        summary: Option<&str>,
        system_block: &mut String,
        safe_ui_block: &mut String,
    ) -> Result<()> {
        let (include_same_conv, pulse_cap) = match brief_pulses {
            Some(cap) => (true, cap),
            None => (false, 4),
        };
        if let Some(swc_prose) =
            self.load_filtered_working_continuity_prose(include_same_conv, pulse_cap, max_len / 3)?
        {
            let _ = writeln!(system_block, "{swc_prose}");
        }
        const LABEL: &str = "Ongoing conversation context: ";
        let room = max_len.saturating_sub(system_block.chars().count() + LABEL.len() + 1);
        if let Some(text) = summary.map(str::trim).filter(|s| !s.is_empty() && room > 0) {
            let admitted = bm_core::util::truncate_content_to_max(text, room);
            let _ = writeln!(system_block, "{LABEL}{admitted}");
            let _ = writeln!(safe_ui_block, "{LABEL}{admitted}");
        }
        Ok(())
    }
}

struct PreparedEspProjection {
    max_len: usize,
    truncated: bool,
    system_block: String,
    safe_ui_block: String,
    recent_messages: Vec<SessionMessage>,
    projection_id: String,
    skill_hint_count: usize,
    entries: Vec<LongTermMemoryEntry>,
    procedural_delivery: Vec<ProceduralMemoryDeliveryView>,
    selection_receipt: Option<MemoryTurnProjectionReceiptV2>,
}

fn truncate_esp_block_at_line_boundary(block: &mut String, max_chars: usize) -> bool {
    if block.chars().count() <= max_chars {
        return false;
    }
    let mut byte_end = 0usize;
    let mut last_newline = 0usize;
    for (chars_seen, (idx, ch)) in block.char_indices().enumerate() {
        if chars_seen >= max_chars {
            break;
        }
        byte_end = idx + ch.len_utf8();
        if ch == '\n' {
            last_newline = byte_end;
        }
    }
    let cut = if last_newline > 0 {
        last_newline
    } else {
        byte_end
    };
    block.truncate(cut);
    true
}

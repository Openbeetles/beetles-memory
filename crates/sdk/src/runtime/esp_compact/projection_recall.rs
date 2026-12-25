//! Compact Recall & Inhabited Subject Projection for `target-esp` (`SPEH1`).
//!
//! Preserves 100% of Soul constitutional/inward/relationship projection, governed
//! `LongTermMemoryEntry` recall, read-only `SKILL.md` package mounting, dynamic
//! `RuntimeSkill` (`CompactTypedDirect`), and HMAC-signed `selection_receipt`.

mod runtime_skills;
mod selection;

use self::runtime_skills::{EspGovernedProceduralSummary, EspRuntimeSkillEvaluation};

use std::fmt::Write as _;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    CompactMemoryGraph, FacetCoverageSelectionReport, FacetRankFusionReport,
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GraphRecallRerankReport, LongTermMemoryEntry,
    MemoryTurnProjectionReceiptV2, ProceduralProjectionBindingV1, ProceduralProjectionIdentityV1,
    PromptRecallIntent, RuntimeSkillSelectionV1, SessionMessage, SharedFactualPlaneSnapshot,
    StandardAgentSkillSelectionV1, SubjectSoulReadSelectorV1, TemporalMemoryGraphGateReport,
    TranscriptLifecycleState, WorkingRecallInspection, PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
};
use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleModeInput, RuntimeLifecycleOperation,
    RuntimeLifecycleTrigger,
};
use bm_core::skills::{
    build_projected_agent_skill_hints, retrieve_agent_skill_hits, AgentToolExperienceStatusReport,
    RuntimeSkillOwnerLocator,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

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
    MemoryBriefProjectionRequest, MemoryEvalRecallPrivacyReport, MemoryEvalRecallReport,
    MemoryEvalRecallRequest, MemoryEvidenceRefView, MemoryEvidenceRefVisibility,
    MemoryFacetRecallIndexReport, MemoryGraphRecallIndexReport, MemoryProjectionGatewayAuditView,
    MemoryProjectionOutput, MemoryProjectionReport, MemoryProjectionRequest,
    MemoryProjectionSafeAuditReport, MemoryRecallDeliveryReport, MemoryRecallDeliverySafeView,
    MemoryRecallRenderDecision, MemoryRecallReport, MemoryRecallRequest,
    MemoryRecallSelectionDecision, MemoryRecallTemporalOperation, MemoryRenderedEvidenceCapsule,
    ProceduralMemoryDeliveryView, ProviderProjectionPayload, MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
};

use super::long_term_skill_ops::NS_LTM;
use super::MemoryRuntime;

fn contains_ascii_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.is_empty() || nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|window| {
        window
            .iter()
            .zip(nb)
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
    })
}

#[inline(never)]
fn score_ltm_entry_cjk_and_mixed(
    entry: &LongTermMemoryEntry,
    query_lower: &str,
    topic_l: &str,
    content_l: &str,
) -> u32 {
    let mut chars = query_lower.chars();
    if let (Some(first), None) = (chars.next(), chars.next()) {
        if bm_core::util::is_cjk(first) {
            let mut single = 0u32;
            if entry.topic.contains(query_lower) {
                single += 24;
            }
            if entry.content.contains(query_lower) {
                single += 16;
            }
            if entry.keywords.iter().any(|k| k.contains(query_lower)) {
                single += 18;
            }
            return single;
        }
        return 0;
    }

    // 1. Contiguous ASCII alphanumeric runs embedded in spaceless mixed queries
    // (e.g. "oom怎么排查", "4090显卡"), zero heap allocation.
    let bytes = query_lower.as_bytes();
    let mut ascii_bonus = 0u32;
    let mut i = 0usize;
    while i < bytes.len() && ascii_bonus < 36 {
        if bytes[i].is_ascii_alphanumeric() {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
            {
                i += 1;
            }
            let run = query_lower[start..i].trim_matches(|c| c == '-' || c == '_');
            let bounded_by_space = (start == 0 || bytes[start - 1].is_ascii_whitespace())
                && (i == bytes.len() || bytes[i].is_ascii_whitespace());
            if run.len() >= 2 && !bounded_by_space {
                if topic_l.contains(run) {
                    ascii_bonus = (ascii_bonus + 16).min(36);
                }
                if content_l.contains(run) {
                    ascii_bonus = (ascii_bonus + 10).min(36);
                }
                if entry
                    .keywords
                    .iter()
                    .any(|k| contains_ascii_ignore_case(k, run))
                {
                    ascii_bonus = (ascii_bonus + 14).min(36);
                }
            }
        } else {
            i += 1;
        }
    }

    // 2. Pure CJK 2-gram sliding window with zero heap allocations.
    // CJK characters are case-invariant, so slice query_lower directly.
    let mut cjk_bonus = 0u32;
    let mut prev: Option<(usize, char)> = None;
    for (idx, ch) in query_lower.char_indices() {
        if let Some((prev_idx, prev_ch)) = prev {
            if bm_core::util::is_cjk(prev_ch) && bm_core::util::is_cjk(ch) {
                let gram = &query_lower[prev_idx..idx + ch.len_utf8()];
                if entry.topic.contains(gram) {
                    cjk_bonus = (cjk_bonus + 10).min(40);
                }
                if entry.content.contains(gram) {
                    cjk_bonus = (cjk_bonus + 6).min(40);
                }
                if entry.keywords.iter().any(|k| k.contains(gram)) {
                    cjk_bonus = (cjk_bonus + 8).min(40);
                }
                if cjk_bonus >= 40 {
                    break;
                }
            }
        }
        prev = Some((idx, ch));
    }

    ascii_bonus.saturating_add(cjk_bonus)
}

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
            .any(|k| contains_ascii_ignore_case(k, term))
        {
            score += 15;
        }
    }
    score.saturating_add(score_ltm_entry_cjk_and_mixed(
        entry,
        query_lower,
        &topic_l,
        &content_l,
    ))
}

impl MemoryRuntime {
    fn visible_agent_skill_hits(
        &self,
        query: &str,
        applicability: &bm_core::memory::ProceduralApplicabilityContextV1,
    ) -> Vec<bm_core::skills::AgentSkillRecallHit> {
        if !self
            .capabilities
            .procedural_learning
            .standard_agent_skill_mount
            .visible
            || !self.procedural_subject_active()
        {
            return Vec::new();
        }
        let registry = &self.config.agent_skill_registry;
        let mut hits = retrieve_agent_skill_hits(registry, query, registry.packages.len());
        hits.retain(|hit| applicability.permits_agent_skill_scope(&hit.scope));
        hits.truncate(4);
        hits
    }

    fn load_visible_ltm_entries_with_stats(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<(Vec<LongTermMemoryEntry>, u32, u32)> {
        let prefix = self.ltm_prefix();
        let rows = self
            .config
            .store
            .list_json_prefix_boxed::<LongTermMemoryEntry>(NS_LTM, &prefix, 256)?;
        let query_lower = query.trim().to_ascii_lowercase();
        let mut scanned = 0u32;
        let mut private_raw = 0u32;
        let mut scored = Vec::new();
        for (key, entry) in rows {
            scanned = scanned.saturating_add(1);
            if !entry.privacy.projection_content_allowed() {
                private_raw = private_raw.saturating_add(1);
                continue;
            }
            if !self.visible_fact(&key, &entry)? {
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
        Ok((
            scored.into_iter().map(|(_, e)| *e).collect(),
            scanned,
            private_raw,
        ))
    }

    pub(super) fn load_visible_ltm_entries(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(self.load_visible_ltm_entries_with_stats(query, limit)?.0)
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
        for seq in (head.visible_start()..=head.effective_settled_last())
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
        procedural_summary: EspGovernedProceduralSummary,
    ) -> Result<(
        Box<GovernedRecallPublicReportV1>,
        Box<GovernedRecallOperatorReportV1>,
    )> {
        let public_report = self.build_public_governed_report_boxed(
            budget,
            temporal_operation,
            selected_entries,
            procedural_delivery,
            procedural_summary,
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
        procedural_summary: EspGovernedProceduralSummary,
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
        let priv_ref = RecallPrivateAdmissionCommitmentRef::derive(&[
            &disclosure_flags,
            self.config.memory_space_id.as_bytes(),
            self.config.subject_id.as_bytes(),
            self.config.scoped_runtime.actor_subject_id.as_bytes(),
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
            privacy_suppression_count: procedural_summary.privacy_suppression_count,
            profile_suppression_count: procedural_summary.profile_suppression_count,
            budget_suppression_count: procedural_summary.budget_suppression_count,
            integrity_failures: Vec::new(),
        })
    }

    #[inline(never)]
    pub fn recall(&self, request: MemoryRecallRequest) -> Result<MemoryRecallReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let mut store = self.config.store.as_ref();
        let root = store
            .subject_authority_root(self.memory_space_id())?
            .ok_or_else(|| Error::config_code("subject_authority", "missing_root"))?;
        let selection = crate::store::sharing::recall::select(
            &mut store,
            self,
            &root,
            &request,
            self.share_mount()?.2,
        )?;
        let mut report = self.recall_boxed(request)?;
        if let Some(selection) = selection {
            report.shared_facts = selection.disclose(store, &root, self)?;
        }
        Ok(*report)
    }

    #[inline(never)]
    fn recall_boxed(&self, request: MemoryRecallRequest) -> Result<Box<MemoryRecallReport>> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        if matches!(
            request.temporal_operation,
            MemoryRecallTemporalOperation::HistoricalAsOf { .. }
        ) {
            return Err(self.reject_unsupported_on_esp(
                "governed_historical_recall",
                "historical_as_of_recall",
                "recall.historical_as_of",
            ));
        }
        if !request.structured_query_facets.is_empty() {
            return Err(self.reject_unsupported_on_esp(
                "memory_facet_query",
                "memory_facet_query",
                "recall.facet_query",
            ));
        }
        self.ensure_visible("recall", self.capabilities.recall)?;
        let _guard = self.config.store.transcript_guard()?;
        let recall_budget = self.shared_runtime_budget();
        let max_sel = recall_budget
            .recall_delivery_budget
            .max_selected_candidates
            .max(1);
        let limit = request.limit.clamp(1, max_sel);
        let (mut entries, scanned_ltm, private_raw_ltm) =
            self.load_visible_ltm_entries_with_stats(&request.query, limit.max(max_sel.min(6)))?;
        let working =
            self.working_from_selected(&request.query, &entries[..entries.len().min(6)])?;
        entries.truncate(limit);
        let skill_hits = self.visible_agent_skill_hits(
            &request.query,
            &self.procedural_applicability_for_conversation(
                self.config.scope.conversation_id_or_chat_id(),
            )?,
        );
        let (delivery_report, source_candidate_ids) =
            Self::recall_delivery(&entries, request.limit, &recall_budget);
        let now_secs = self.config.clock.now_secs().max(1);
        let rskill_eval =
            self.evaluate_esp_runtime_skills(&request.query, &recall_budget, now_secs)?;
        let mut procedural_delivery_reports: Vec<ProceduralMemoryDeliveryView> = rskill_eval
            .items
            .into_iter()
            .map(|skill| ProceduralMemoryDeliveryView {
                candidate_ref: skill.candidate_ref,
                matched: skill.matched,
                selected: skill.selected,
                rendered: false,
                drop_reasons: skill.drop_reasons,
            })
            .collect();
        procedural_delivery_reports.compact_sort_by(|a, b| a.candidate_ref.cmp(&b.candidate_ref));
        let (pub_rep, op_rep) = self.build_governed_reports_boxed(
            &recall_budget,
            request.temporal_operation,
            &entries,
            &procedural_delivery_reports,
            rskill_eval.summary,
        )?;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recall,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::Noop,
            false,
            "recall_completed",
        );
        let privacy_passed = entries
            .iter()
            .all(|entry| entry.privacy.projection_content_allowed());
        Ok(Box::new(MemoryRecallReport {
            shared_facts: Vec::new(),
            query: request.query,
            temporal_operation: request.temporal_operation,
            procedural_delivery_reports,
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
                passed: privacy_passed,
                checked_long_term_owner_count: scanned_ltm,
                checked_evidence_document_owner_count: 0,
                private_raw_candidate_count: private_raw_ltm,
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

    #[inline(never)]
    pub(super) fn build_working_inspection(
        &self,
        query: &str,
    ) -> Result<Box<WorkingRecallInspection>> {
        let _guard = self.config.store.transcript_guard()?;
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
        Err(Error::capability_unavailable(
            "eval_recall",
            "eval_recall",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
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
            return Err(self.reject_unsupported_on_esp(
                "external_grounded_snippets",
                "external_grounded_snippets",
                "project.external_grounded_snippets",
            ));
        }
        let _ = options.perception_host;
        let selector = options.resolved_soul_selector(request.temporal_operation)?;
        self.project_internal(request, selector, None)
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
            return Err(self.reject_unsupported_on_esp(
                "external_grounded_snippets",
                "external_grounded_snippets",
                "project.external_grounded_snippets",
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
            options.resolved_soul_selector(request.temporal_operation)?,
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
            return Err(self.reject_unsupported_on_esp(
                "external_grounded_snippets",
                "external_grounded_snippets",
                "project.external_grounded_snippets",
            ));
        }
        let _ = options.perception_host;
        Ok(self
            .project_internal_boxed(
                &request,
                options
                    .resolved_soul_selector(request.temporal_operation)?
                    .as_ref(),
                None,
            )?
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
        if matches!(
            request.temporal_operation,
            MemoryRecallTemporalOperation::HistoricalAsOf { .. }
        ) {
            return Err(self.reject_unsupported_on_esp(
                "governed_historical_recall",
                "historical_as_of_recall",
                "project.historical_as_of",
            ));
        }
        self.ensure_visible("project", self.capabilities.projection)?;
        let _guard = self.config.store.transcript_guard()?;
        let key = self.projection_conversation_key()?;
        let (after, summary) = self.projected_summary(&key)?;
        let recent_messages = if brief_spec.is_some() || request.recent_messages_limit == 0 {
            Vec::new()
        } else {
            self.load_recent_session_messages(&key, after, request.recent_messages_limit)?
        };
        let budget = self.shared_runtime_budget();
        let include_proc = self.procedural_subject_active()
            && brief_spec.is_none_or(|(_, _, proc_hints)| proc_hints);
        let rskill_eval = if include_proc {
            let now_secs = self.config.clock.now_secs().max(1);
            self.evaluate_esp_runtime_skills(&request.user_query, &budget, now_secs)?
        } else {
            Box::new(EspRuntimeSkillEvaluation::empty())
        };
        self.project_with_recent(
            request,
            soul_selector,
            brief_spec,
            recent_messages,
            summary.as_deref(),
            &budget,
            rskill_eval,
        )
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn project_with_recent(
        &self,
        request: &MemoryProjectionRequest,
        soul_selector: Option<&SubjectSoulReadSelectorV1>,
        brief_spec: Option<(usize, usize, bool)>,
        recent_messages: Vec<SessionMessage>,
        summary: Option<&str>,
        budget: &bm_core::budget::RuntimeBudgetReport,
        rskill_eval: Box<EspRuntimeSkillEvaluation>,
    ) -> Result<Box<MemoryProjectionOutput>> {
        let admission = self.lifecycle.admit(
            RuntimeLifecycleOperation::Project,
            RuntimeLifecycleTrigger::SdkCall,
            request.mode_input,
        );
        let max_sel = budget.recall_delivery_budget.max_selected_candidates.max(1);
        let factual_cap = brief_spec.map_or(6, |(_, facts, _)| facts).min(max_sel);
        let (entries, _, private_raw_ltm) = if factual_cap == 0 {
            (Vec::new(), 0, 0)
        } else {
            self.load_visible_ltm_entries_with_stats(&request.user_query, factual_cap)?
        };
        let max_len = budget.projection_render_chars_for_request(request.system_max_len, None);
        let mut system_block = String::with_capacity(max_len.min(1536));
        let mut safe_ui_block = String::new();
        let mut withheld_sources = 0usize;
        if soul_selector.is_some() {
            withheld_sources +=
                self.append_soul_blocks(soul_selector, max_len, &mut system_block)?;
        }
        withheld_sources += self.append_continuity_blocks(
            max_len,
            brief_spec.map(|(pulses, _, _)| pulses),
            summary,
            admission.private_depth_allowed,
            &mut system_block,
            &mut safe_ui_block,
        )?;
        let prep = self.prepare_esp_projection_parts(
            request,
            soul_selector.is_some(),
            brief_spec,
            (
                max_len,
                system_block,
                safe_ui_block,
                withheld_sources,
                private_raw_ltm as usize,
                admission.private_depth_allowed,
            ),
            entries,
            recent_messages,
            rskill_eval,
        )?;
        self.assemble_projection_output_boxed(
            budget,
            request.temporal_operation,
            request.mode_input,
            prep,
        )
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn prepare_esp_projection_parts(
        &self,
        request: &MemoryProjectionRequest,
        include_soul: bool,
        brief_spec: Option<(usize, usize, bool)>,
        text: (usize, String, String, usize, usize, bool),
        mut entries: Vec<LongTermMemoryEntry>,
        recent_messages: Vec<SessionMessage>,
        rskill_eval: Box<EspRuntimeSkillEvaluation>,
    ) -> Result<Box<PreparedEspProjection>> {
        let (
            max_len,
            mut system_block,
            mut safe_ui_block,
            mut withheld_source_count,
            private_raw_ltm,
            private_depth_allowed,
        ) = text;
        let include_proc = self.procedural_subject_active()
            && brief_spec.is_none_or(|(_, _, proc_hints)| proc_hints);
        let applicability = self.procedural_applicability_for_conversation(
            self.config.scope.conversation_id_or_chat_id(),
        )?;
        let EspRuntimeSkillEvaluation {
            items: evaluated_rskills,
            summary: procedural_summary,
        } = *rskill_eval;
        let selected = self.append_memory_and_skill_blocks(
            &request.user_query,
            max_len,
            include_proc.then_some(&applicability),
            &mut entries,
            &evaluated_rskills,
            (&mut system_block, &mut safe_ui_block),
        );
        withheld_source_count += entries
            .iter()
            .filter(|entry| !entry.privacy.shared_fact_surface_allowed())
            .count()
            + selected.standard.len()
            + selected.runtime.len();
        let skill_hint_count = selected.standard.len();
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
                    include_soul,
                    &projection_id,
                    &delivery_digest,
                    applicability,
                    selected.standard,
                    selected.runtime,
                )?
                .map(|b| *b),
        };
        Ok(Box::new(PreparedEspProjection {
            max_len,
            truncated: selected.truncated,
            dropped: selected.dropped,
            dropped_entries: selected.dropped_entries,
            system_block,
            safe_ui_block,
            recent_messages,
            projection_id,
            skill_hint_count,
            entries,
            procedural_delivery: selected.delivery,
            procedural_summary,
            selection_receipt,
            delivery_digest,
            withheld_source_count,
            private_raw_ltm,
            private_depth_allowed,
        }))
    }

    #[inline(never)]
    fn sign_turn_projection_receipt(
        &self,
        turn_id: &str,
        include_soul: bool,
        projection_id: &str,
        delivery_digest: &str,
        applicability: bm_core::memory::ProceduralApplicabilityContextV1,
        mut std_skills: Vec<StandardAgentSkillSelectionV1>,
        rskill_selections: Vec<RuntimeSkillSelectionV1>,
    ) -> Result<Option<Box<MemoryTurnProjectionReceiptV2>>> {
        let Some(signer) = &self.config.procedural_selection_signer else {
            return Ok(None);
        };
        let now = self.config.clock.now_secs().max(1);
        let conv_id = self.config.scope.conversation_id_or_chat_id().to_owned();
        std_skills.compact_sort_by(|a, b| a.package_id.cmp(&b.package_id));
        std_skills.dedup_by(|a, b| a.package_id == b.package_id);
        let mut receipt = Box::new(MemoryTurnProjectionReceiptV2 {
            soul_source_admission: if include_soul {
                self.current_soul_turn_source_admission()?
            } else {
                None
            },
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
            dropped,
            dropped_entries,
            system_block,
            safe_ui_block,
            recent_messages,
            projection_id,
            skill_hint_count,
            entries,
            procedural_delivery,
            procedural_summary,
            selection_receipt,
            delivery_digest,
            withheld_source_count,
            private_raw_ltm,
            private_depth_allowed,
        } = *prep;
        let entry_count = entries.len();
        let privacy_suppressed = procedural_summary.privacy_suppression_count as usize;
        let (governed_public_report, governed_operator_report) = self
            .build_governed_reports_boxed(
                budget,
                temporal_operation,
                &entries,
                &procedural_delivery,
                procedural_summary,
            )?;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Project,
            RuntimeLifecycleTrigger::SdkCall,
            mode_input,
            RuntimeLifecycleEffect::Noop,
            false,
            "projection_completed",
        );
        let private_policy_allowed = self.config.privacy_policy.private_plane_projection_allowed;
        let runtime_private_context_allowed = private_policy_allowed && private_depth_allowed;
        let private_gate_reason = if runtime_private_context_allowed {
            "runtime_private_context_allowed_foreground_disclosure_requires_protocol"
        } else if !private_policy_allowed {
            "privacy_policy_denied"
        } else {
            "lifecycle_private_depth_denied"
        };
        let markers = &bm_core::memory::FORBIDDEN_PROJECTION_PRIVATE_MARKERS;
        let raw_private_violation_count = [&system_block, &safe_ui_block]
            .into_iter()
            .flat_map(|s| {
                markers.iter().filter(|m| {
                    s.as_bytes()
                        .windows(m.len())
                        .any(|w| w.eq_ignore_ascii_case(m.as_bytes()))
                })
            })
            .count();
        let delivery_digest_verified = selection_receipt
            .as_ref()
            .is_none_or(|receipt| receipt.delivery_digest == delivery_digest);
        let ui_chars = safe_ui_block.chars().count();
        let audit = MemoryProjectionSafeAuditReport {
            projection_id: projection_id.clone(),
            source_budget_chars: budget.projection_source_budget.context_assembly_max_chars,
            render_budget_chars: max_len,
            injected: !system_block.is_empty(),
            truncated,
            runtime_private_context_allowed,
            foreground_disclosure_allowed: false,
            private_gate_reason: private_gate_reason.to_owned(),
            evidence_ref_count: entry_count,
            budget_decision_count: 2usize.saturating_add(usize::from(truncated)),
            privacy_decision_count: 1usize
                .saturating_add(private_raw_ltm)
                .saturating_add(privacy_suppressed),
            dropped_candidate_count: dropped,
            faithfulness_passed: true,
            unsupported_claim_count: 0,
            disclosure_integrity_passed: raw_private_violation_count == 0,
            raw_private_violation_count: raw_private_violation_count as u32,
            graph_used: false,
            graph_maintenance_required: false,
            graph_read_path_mutation_delta: 0,
            delivery_digest_verified,
            delivery_digest_candidate_count: entry_count.saturating_add(
                procedural_delivery
                    .iter()
                    .filter(|item| item.rendered)
                    .count(),
            ),
            agent_skill_selected_count: skill_hint_count,
            agent_tool_selected_count: 0,
            agent_tool_cold_start_selection_used: false,
            agent_tool_rejection_count: 0,
        };
        let redacted = safe_ui_block != system_block || withheld_source_count > 0;
        let gateway_audit = MemoryProjectionGatewayAuditView {
            projection_id,
            provider_projection_chars: system_block.chars().count(),
            block: safe_ui_block.clone(),
            redacted,
            redacted_source_count: withheld_source_count,
        };
        let recall_delivery = MemoryRecallDeliverySafeView {
            selected_count: entry_count + dropped_entries,
            rendered_count: entry_count,
            redacted_candidate_count: 0,
            rendered_chars: safe_ui_block.chars().count(),
            render_growth: 0,
            integrity_failures: Vec::new(),
            delivery_drop_reasons: vec![
                "projection_render_budget_exceeded".to_owned();
                dropped_entries
            ],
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
    ) -> Result<usize> {
        let mut withheld = 0usize;
        if let Some(soul_block) =
            self.render_active_soul_constitutional_section(soul_selector, max_len / 2)?
        {
            system_block.push_str(&soul_block);
            system_block.push('\n');
            withheld += 1;
        }
        let inward = self.load_soul_inward()?;
        if let Some(sm) = &inward.self_model {
            if !sm.self_narrative.trim().is_empty() {
                let _ = writeln!(
                    system_block,
                    "I understand myself this way: {}.",
                    sm.self_narrative.trim().trim_end_matches(&['.', '。'][..])
                );
                withheld += 1;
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
                withheld += 1;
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
                withheld += 1;
            }
        }
        Ok(withheld)
    }

    #[inline(never)]
    fn append_continuity_blocks(
        &self,
        max_len: usize,
        brief_pulses: Option<usize>,
        summary: Option<&str>,
        private_depth_allowed: bool,
        system_block: &mut String,
        safe_ui_block: &mut String,
    ) -> Result<usize> {
        let mut withheld = 0usize;
        let (include_same_conv, pulse_cap) = match brief_pulses {
            Some(cap) => (true, cap),
            None => (false, 4),
        };
        if let Some(swc_prose) = self.load_filtered_working_continuity_prose(
            include_same_conv,
            pulse_cap,
            max_len / 3,
            private_depth_allowed,
        )? {
            let _ = writeln!(system_block, "{swc_prose}");
            withheld += 1;
        }
        const LABEL: &str = "Ongoing conversation context: ";
        let room = max_len.saturating_sub(system_block.chars().count() + LABEL.len() + 1);
        if let Some(text) = summary.map(str::trim).filter(|s| !s.is_empty() && room > 0) {
            let admitted = bm_core::util::truncate_content_to_max(text, room);
            let _ = writeln!(system_block, "{LABEL}{admitted}");
            let _ = writeln!(safe_ui_block, "{LABEL}{admitted}");
        }
        Ok(withheld)
    }
}

struct PreparedEspProjection {
    max_len: usize,
    truncated: bool,
    dropped: usize,
    dropped_entries: usize,
    system_block: String,
    safe_ui_block: String,
    recent_messages: Vec<SessionMessage>,
    projection_id: String,
    skill_hint_count: usize,
    entries: Vec<LongTermMemoryEntry>,
    procedural_delivery: Vec<ProceduralMemoryDeliveryView>,
    procedural_summary: EspGovernedProceduralSummary,
    selection_receipt: Option<MemoryTurnProjectionReceiptV2>,
    delivery_digest: String,
    withheld_source_count: usize,
    private_raw_ltm: usize,
    private_depth_allowed: bool,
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

#[cfg(test)]
mod esp_score_tests {
    use super::*;
    use bm_core::memory::{
        LongTermMemoryConfidence, LongTermMemoryFreshness, LongTermMemoryKind,
        LongTermMemoryProvenance, LongTermMemorySourceScope, LongTermMemorySourceType,
        MemoryEvidenceAuthority, MemoryPrivacyClass, MemorySubjectVisibilityPolicy,
    };

    fn sample_entry(topic: &str, content: &str, keywords: &[&str]) -> LongTermMemoryEntry {
        LongTermMemoryEntry {
            id: "ltm:esp-score".into(),
            kind: LongTermMemoryKind::Fact,
            topic: topic.into(),
            content: content.into(),
            keywords: keywords.iter().map(|s| (*s).into()).collect(),
            privacy: MemoryPrivacyClass::SharedWithSubject,
            source_chat_id: Some("chat:esp".into()),
            source_type: LongTermMemorySourceType::Conversation,
            source_scope: LongTermMemorySourceScope::User,
            subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
            confidence: LongTermMemoryConfidence::High,
            freshness: LongTermMemoryFreshness::Stable,
            stale_hint: Default::default(),
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 1,
            created_at: 10,
            updated_at: 10,
            observed_at: 10,
            last_confirmed_at: None,
            source_revision: Some(1),
            owner_revision: 1,
            last_used_at: 0,
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,
        }
    }

    #[test]
    fn esp_score_handles_spaceless_cjk_single_char_and_mixed_ascii_cjk_queries() {
        let allergy = sample_entry(
            "饮食禁忌",
            "对花生严重过敏，外出就餐必须避开坚果。",
            &["忌口", "饮食限制", "花生过敏"],
        );
        let gpu = sample_entry(
            "开发机硬件",
            "主力机器装了一张 RTX 4090 显卡，偶尔跑大模型会触发 OOM。",
            &["显卡", "爆内存", "OOM"],
        );
        let unrelated = sample_entry("天气备忘", "明天上午十点开会讨论季度预算。", &["会议"]);

        // Spaceless colloquial Chinese query matches via CJK 2-gram & semantic keyword.
        assert!(
            score_ltm_entry(&allergy, "晚上聚餐有什么忌口吗")
                > score_ltm_entry(&unrelated, "晚上聚餐有什么忌口吗")
        );
        // Single-char CJK query matches directly.
        assert!(score_ltm_entry(&allergy, "茶") <= 1);
        let tea = sample_entry("饮品", "喜欢龙井茶", &["茶"]);
        assert!(score_ltm_entry(&tea, "茶") > score_ltm_entry(&unrelated, "茶"));
        // Spaceless mixed ASCII+CJK queries match ASCII runs ("oom", "4090") + CJK 2-grams.
        assert!(score_ltm_entry(&gpu, "oom怎么排查") > score_ltm_entry(&unrelated, "oom怎么排查"));
        assert!(
            score_ltm_entry(&gpu, "4090显卡够用吗") > score_ltm_entry(&unrelated, "4090显卡够用吗")
        );
    }
}

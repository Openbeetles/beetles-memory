//! Compact Recall & Inhabited Subject Projection for `target-esp` (`SPEH1`).
//!
//! Preserves 100% of Soul constitutional/inward/relationship projection, governed
//! `LongTermMemoryEntry` recall, read-only `SKILL.md` package mounting, dynamic
//! `RuntimeSkill` (`CompactTypedDirect`), and HMAC-signed `selection_receipt`.

mod governed_views;
mod runtime_skills;
mod selection;

use self::runtime_skills::{EspGovernedProceduralSummary, EspRuntimeSkillEvaluation};

use std::fmt::Write as _;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    LongTermMemoryEntry, MemoryTurnProjectionReceiptV2, ProceduralProjectionBindingV1,
    ProceduralProjectionIdentityV1, PromptRecallIntent, QueryFacetInput, RuntimeSkillSelectionV1,
    SessionMessage, SharedFactualPlaneSnapshot, StandardAgentSkillSelectionV1,
    SubjectSoulReadSelectorV1, TranscriptLifecycleState, WorkingRecallInspection,
    PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
};
use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleModeInput, RuntimeLifecycleOperation,
    RuntimeLifecycleTrigger,
};
use bm_core::skills::{
    build_projected_agent_skill_hints, retrieve_agent_skill_hits, RuntimeSkillOwnerLocator,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::governed_report::domain_separated_sha256;
use crate::ops::{
    MemoryBriefProjectionRequest, MemoryEvalRecallReport, MemoryEvalRecallRequest,
    MemoryProjectionGatewayAuditView, MemoryProjectionOutput, MemoryProjectionReport,
    MemoryProjectionRequest, MemoryProjectionSafeAuditReport, MemoryRecallDeliverySafeView,
    MemoryRecallReport, MemoryRecallRequest, MemoryRecallTemporalOperation,
    ProceduralMemoryDeliveryView, ProviderProjectionPayload,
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
    pub fn recall(&self, request: MemoryRecallRequest) -> Result<MemoryRecallReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let mut report = self.recall_boxed(&request)?;
        self.attach_shared_recall_facts(&request, &mut report)?;
        Ok(*report)
    }

    #[inline(never)]
    fn recall_boxed(&self, request: &MemoryRecallRequest) -> Result<Box<MemoryRecallReport>> {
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
        let state_hex = self.config.store.state_digest()?;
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
            private_raw_ltm as u64,
            &state_hex,
        );
        Ok(self.assemble_recall_report_boxed(
            request.query.clone(),
            request.temporal_operation,
            procedural_delivery_reports,
            skill_hits,
            working,
            source_candidate_ids,
            delivery_report,
            &entries,
            scanned_ltm,
            pub_rep,
            op_rep,
        ))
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

    #[inline(never)]
    fn reject_unsupported_projection_request(
        &self,
        temporal: MemoryRecallTemporalOperation,
        facets: &[QueryFacetInput],
    ) -> Result<()> {
        if matches!(
            temporal,
            MemoryRecallTemporalOperation::HistoricalAsOf { .. }
        ) {
            return Err(self.reject_unsupported_on_esp(
                "governed_historical_recall",
                "historical_as_of_recall",
                "project.historical_as_of",
            ));
        }
        if !facets.is_empty() {
            return Err(self.reject_unsupported_on_esp(
                "memory_facet_query",
                "memory_facet_query",
                "project.facet_query",
            ));
        }
        Ok(())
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
        self.reject_unsupported_projection_request(
            request.temporal_operation,
            &request.structured_query_facets,
        )?;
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
        self.reject_unsupported_projection_request(
            request.temporal_operation,
            &request.structured_query_facets,
        )?;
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
        self.reject_unsupported_projection_request(
            request.temporal_operation,
            &request.structured_query_facets,
        )?;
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
        self.reject_unsupported_projection_request(
            request.temporal_operation,
            &request.structured_query_facets,
        )?;
        self.ensure_visible("project", self.capabilities.projection)?;
        let _guard = self.config.store.transcript_guard()?;
        let state_hex = self.config.store.state_digest()?;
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
            &state_hex,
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
        state_hex: &str,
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
                self.append_soul_constitutional_block(soul_selector, max_len, &mut system_block)?;
            withheld_sources += self.append_soul_inward_block(&mut system_block)?;
            withheld_sources += self.append_soul_rel_block(&mut system_block)?;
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
            state_hex,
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
        state_hex: &str,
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
        let (governed_public_report, governed_operator_report) = self.build_governed_reports_boxed(
            budget,
            temporal_operation,
            &entries,
            &procedural_delivery,
            procedural_summary,
            private_raw_ltm as u64,
            state_hex,
        );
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
    fn append_soul_constitutional_block(
        &self,
        soul_selector: Option<&SubjectSoulReadSelectorV1>,
        max_len: usize,
        system_block: &mut String,
    ) -> Result<usize> {
        if let Some(soul_block) =
            self.render_active_soul_constitutional_section(soul_selector, max_len / 2)?
        {
            system_block.push_str(&soul_block);
            system_block.push('\n');
            return Ok(1);
        }
        Ok(0)
    }

    #[inline(never)]
    fn append_soul_inward_block(&self, system_block: &mut String) -> Result<usize> {
        let mut withheld = 0usize;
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
        Ok(withheld)
    }

    #[inline(never)]
    fn append_soul_rel_block(&self, system_block: &mut String) -> Result<usize> {
        let rel = self.load_soul_rel()?;
        if let Some(ov) = &rel.outer_voice {
            if !ov.tone.trim().is_empty() {
                let _ = writeln!(
                    system_block,
                    "My way of speaking follows {}.",
                    ov.tone.trim().trim_end_matches(&['.', '。'][..])
                );
                return Ok(1);
            }
        }
        Ok(0)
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

//! Compact Long-Term Memory, Candidate Write & `RuntimeSkill` Operations for `target-esp`.

use bm_core::memory::{
    LongTermControlOperation, LongTermMemoryConfidence, LongTermMemoryDraft, LongTermMemoryEntry,
    LongTermMemoryFreshness, LongTermMemoryProvenance, LongTermMemorySourceScope,
    LongTermMemorySourceType, LongTermMemoryStaleHint, LongTermMemoryTombstone,
    MemoryCandidateContent, MemoryCandidateSemanticDecision, MemoryCandidateTarget,
    MemoryDeferredGovernanceImpactReport, MemoryLongTermAffectedRecord,
    MemoryLongTermControlDecision, MemoryLongTermMutation,
    MemoryLongTermMutationReport as CoreMemoryLongTermMutationReport, MemoryLongTermRecordReport,
    MemoryLongTermTargetResolutionReport, MemoryLongTermTombstoneRef, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryMutationReceipt,
    MemoryPrivacyClass, MemoryProjectionImpactReport, MemorySemanticJudgmentSource,
    MemorySubjectVisibilityPolicy, LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
};
use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleModeInput, RuntimeLifecycleOperation,
    RuntimeLifecycleTrigger,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use super::store::CompactMutation;
use crate::ops::{
    MemoryEvidenceDocumentReadReport, MemoryEvidenceDocumentReadRequest,
    MemoryGovernancePolicyMutationReport, MemoryGraphIntegrityMaintenanceReport,
    MemoryGraphIntegrityMaintenanceRequest, MemoryLongTermDetailReport,
    MemoryLongTermDetailRequest, MemoryLongTermListReport, MemoryLongTermListRequest,
    MemoryLongTermMutationReport, MemoryLongTermMutationRequest, MemoryLongTermPolicyDetailReport,
    MemoryLongTermPolicyDetailRequest, MemoryLongTermPolicyListReport,
    MemoryLongTermPolicyListRequest, MemoryLongTermPolicyRequest, MemoryMutationExecution,
    MemoryWriteReport, MemoryWriteRequest, MemoryWriteTransactionReport,
    TemporalMemoryGraphMutationReport, TemporalMemoryGraphWriteRequest,
};
use crate::runtime_facade_types::validate_public_memory_write_authority;
use crate::store_internal::event::MemoryStoreEventKind;
use crate::store_internal::mutation::StoreMutationBudgetReport;

use super::store::CompactEspStore;
use super::MemoryRuntime;

pub(super) type FactRevisionBatch =
    std::collections::BTreeMap<String, (u64, u64, MemoryPrivacyClass, LongTermMemorySourceScope)>;

pub(super) const NS_LTM: &str = "ltm";
pub(super) const NS_LTM_TOMB: &str = "ltm_tomb";
pub(super) const NS_RSKILL: &str = "rskill";

/// One source of truth for the physical partition and its allowed private scope.
/// An internal worker may write a different partition only for a verified turn.
pub(super) struct FactPartition {
    scope: Box<bm_core::memory::PrivateFactScope>,
    digest: String,
}

impl FactPartition {
    pub(super) fn new(scope: bm_core::memory::PrivateFactScope) -> Result<Self> {
        let digest = bm_core::compact_runtime::digest::digest_json_parts_hex(&[
            &"bm/esp/fact-partition/1",
            &scope,
        ])
        .map_err(|err| Error::config("esp_fact_partition", err.to_string()))?;
        Ok(Self {
            scope: Box::new(scope),
            digest,
        })
    }

    pub(super) fn scope(&self) -> &bm_core::memory::PrivateFactScope {
        &self.scope
    }
    pub(super) fn digest(&self) -> &str {
        &self.digest
    }

    pub(super) fn visibility(&self) -> MemorySubjectVisibilityPolicy {
        MemorySubjectVisibilityPolicy::Private(self.scope.clone())
    }

    fn prefix(&self) -> String {
        format!("ltm:{}:", self.digest)
    }

    pub(super) fn key(&self, id: &str) -> String {
        format!("{}{id}", self.prefix())
    }

    pub(super) fn tomb_key(&self, id: &str) -> String {
        format!("tomb:{}:{id}", self.digest)
    }

    fn permits(&self, visibility: &MemorySubjectVisibilityPolicy) -> bool {
        visibility.private_scope() == Some(self.scope.as_ref())
    }

    fn visible(
        &self,
        store: &CompactEspStore,
        key: &str,
        entry: &LongTermMemoryEntry,
    ) -> Result<bool> {
        Ok(key == self.key(&entry.id)
            && entry.privacy.projection_content_allowed()
            && self.permits(&entry.subject_visibility)
            && store
                .get_raw(NS_LTM_TOMB, &self.tomb_key(&entry.id))?
                .is_none())
    }
}

impl MemoryRuntime {
    pub(super) fn ltm_prefix(&self) -> String {
        self.config.fact_partition.prefix()
    }

    pub(super) fn ltm_key(&self, record_id: &str) -> String {
        self.config.fact_partition.key(record_id)
    }

    pub(super) fn ltm_tomb_key(&self, record_id: &str) -> String {
        self.config.fact_partition.tomb_key(record_id)
    }

    pub(super) fn visible_ltm_count(&self) -> Result<usize> {
        self.config
            .store
            .count_namespace(NS_LTM, &self.ltm_prefix())
    }

    pub(super) fn visible_fact(&self, key: &str, entry: &LongTermMemoryEntry) -> Result<bool> {
        if !self
            .config
            .fact_partition
            .visible(&self.config.store, key, entry)?
            || !entry
                .source_scope
                .permits_chat(entry.source_chat_id.as_deref(), &self.config.scope.chat_id)
        {
            return Ok(false);
        }
        // Compact extraction consumes exactly one whole turn. A citation
        // string alone cannot prove that the source remains readable.
        if entry.source_type != LongTermMemorySourceType::Conversation {
            return Ok(entry.transcript_sources.is_empty());
        }
        let [source] = entry.transcript_sources.as_slice() else {
            return Ok(false);
        };
        if source.memory_space_id != self.config.memory_space_id
            || source.subject_id.as_deref() != Some(self.config.subject_id.as_str())
            || source.message_id.is_some()
            || source.authority.is_some()
        {
            return Ok(false);
        }
        let conversation = bm_core::memory::ConversationKey::new(
            &source.memory_space_id,
            &source.channel_id,
            &source.conversation_id,
        )?;
        let head = self.read_head(&conversation)?;
        let Some(turn) = self.governed_turn(&head, &source.turn_id)? else {
            return Ok(false);
        };
        Ok(source.is_available_for_fact(&turn, entry.subject_visibility.private_scope()))
    }

    fn fact_intent_digest(
        &self,
        request: &dyn bm_core::compact_runtime::digest::JsonDigestPart,
    ) -> Result<String> {
        let digest = bm_core::compact_runtime::digest::digest_json_parts_hex(&[
            &"bm/esp/fact-intent/1",
            &self.config.fact_partition.digest,
            request,
        ])
        .map_err(|err| Error::config("long_term_memory", err.to_string()))?;
        Ok(format!("sha256:{digest}"))
    }

    fn check_privacy_change(current: MemoryPrivacyClass, next: MemoryPrivacyClass) -> Result<()> {
        if !next.projection_content_allowed()
            || (!current.shared_fact_surface_allowed() && next.shared_fact_surface_allowed())
        {
            return Err(Error::config_code(
                "long_term_memory",
                "privacy_change_not_authorized",
            ));
        }
        Ok(())
    }

    #[inline(never)]
    pub(super) fn draft_to_entry_with_batch(
        &self,
        partition: &FactPartition,
        draft: &LongTermMemoryDraft,
        now_secs: u64,
        batch_revs: &mut FactRevisionBatch,
    ) -> Result<Box<LongTermMemoryEntry>> {
        if !partition.permits(&draft.subject_visibility)
            || !draft.privacy.projection_content_allowed()
        {
            return Err(Error::config_code(
                "long_term_memory",
                "private_fact_authority_required",
            ));
        }
        let mut normalized = Self::normalize_ltm_draft_boxed(draft)?;
        let id = normalized.stable_id().ok_or_else(|| {
            Error::invalid_input(
                "long_term_memory",
                "long-term memory draft failed canonical stable_id derivation",
            )
        })?;
        let scope = normalized.resolved_source_scope();
        if !scope.permits_chat(
            normalized.source_chat_id.as_deref(),
            &self.config.scope.chat_id,
        ) {
            return Err(Error::config_code(
                "long_term_memory",
                "chat_scope_mismatch",
            ));
        }
        let chat = normalized
            .source_chat_id
            .take()
            .unwrap_or_else(|| self.config.scope.chat_id.clone());
        let prior = if let Some(previous) = batch_revs.get(&id) {
            Some(*previous)
        } else {
            let key = partition.key(&id);
            match self
                .config
                .store
                .get_json_boxed::<LongTermMemoryEntry>(NS_LTM, &key)?
            {
                Some(entry) if partition.visible(&self.config.store, &key, &entry)? => {
                    if !entry
                        .source_scope
                        .permits_chat(entry.source_chat_id.as_deref(), &self.config.scope.chat_id)
                    {
                        return Err(Error::config_code(
                            "long_term_memory",
                            "chat_scope_mismatch",
                        ));
                    }
                    Some((
                        entry.owner_revision,
                        entry.created_at,
                        entry.privacy,
                        entry.source_scope,
                    ))
                }
                Some(_) => {
                    return Err(Error::config_code(
                        "long_term_memory",
                        "private_fact_authority_required",
                    ))
                }
                None => None,
            }
        };
        let (prev_rev, created_at) = match prior {
            Some((revision, created, privacy, prior_scope)) => {
                if !scope.is_subset_of(prior_scope) {
                    return Err(Error::invalid_input_code(
                        "long_term_memory",
                        "scope_change_requires_authorized_publication",
                    ));
                }
                Self::check_privacy_change(privacy, normalized.privacy)?;
                (revision, created)
            }
            None => (0, now_secs),
        };
        let next_rev = prev_rev.saturating_add(1);
        batch_revs.insert(
            id.clone(),
            (next_rev, created_at, normalized.privacy, scope),
        );
        Ok(Self::build_ltm_entry_boxed(
            id, chat, scope, normalized, created_at, now_secs, next_rev,
        ))
    }

    #[inline(never)]
    fn normalize_ltm_draft_boxed(draft: &LongTermMemoryDraft) -> Result<Box<LongTermMemoryDraft>> {
        draft.normalized().map(Box::new).ok_or_else(|| {
            Error::invalid_input(
                "long_term_memory",
                "long-term memory draft failed canonical normalization",
            )
        })
    }

    #[inline(never)]
    fn build_ltm_entry_boxed(
        id: String,
        chat: String,
        scope: LongTermMemorySourceScope,
        normalized: Box<LongTermMemoryDraft>,
        created_at: u64,
        now_secs: u64,
        next_rev: u64,
    ) -> Box<LongTermMemoryEntry> {
        let normalized = *normalized;
        Box::new(LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,
            id,
            kind: normalized.kind,
            topic: normalized.topic,
            content: normalized.content,
            keywords: normalized.keywords,
            privacy: normalized.privacy,
            source_chat_id: Some(chat),
            source_type: normalized
                .source_type
                .unwrap_or(LongTermMemorySourceType::ManualTool),
            source_scope: scope,
            subject_visibility: normalized.subject_visibility,
            provenance: normalized.provenance,
            confidence: normalized
                .confidence
                .unwrap_or(LongTermMemoryConfidence::High),
            freshness: normalized
                .freshness
                .unwrap_or(LongTermMemoryFreshness::Stable),
            stale_hint: normalized
                .stale_hint
                .unwrap_or(LongTermMemoryStaleHint::None),
            supporting_citations: normalized.supporting_citations,
            canonical_entities: normalized.canonical_entities,
            evidence_count: normalized.evidence_count.unwrap_or(1),
            created_at,
            updated_at: now_secs,
            observed_at: normalized.observed_at.unwrap_or(now_secs),
            last_confirmed_at: Some(now_secs),
            source_revision: normalized.source_revision,
            owner_revision: next_rev,
            last_used_at: 0,
        })
    }

    #[inline(never)]
    fn reject_unsupported_write_request_on_esp(&self, request: &MemoryWriteRequest) -> Result<()> {
        match request {
            MemoryWriteRequest::GovernedEvidenceDocuments { .. } => Err(self
                .reject_unsupported_on_esp(
                    "evidence_document_write",
                    "evidence_document_write",
                    "evidence_document.write",
                )),
            MemoryWriteRequest::LongTermExtraction { extraction }
                if extraction
                    .upserts
                    .iter()
                    .any(|draft| !draft.governed_evidence_refs.is_empty()) =>
            {
                Err(self.reject_unsupported_on_esp(
                    "long_term_governed_evidence",
                    "long_term_governed_evidence",
                    "write.long_term_governed_evidence",
                ))
            }
            MemoryWriteRequest::Candidates { candidates }
                if candidates.iter().any(|cand| {
                    cand.semantic_judgment
                        .as_ref()
                        .is_none_or(|j| j.decision == MemoryCandidateSemanticDecision::Accept)
                        && matches!(
                            cand.governed_target().unwrap_or(&cand.target),
                            MemoryCandidateTarget::LongTermMemory { .. }
                        )
                        && matches!(cand.content, MemoryCandidateContent::Text { .. })
                        && !cand.governed_evidence_refs.is_empty()
                }) =>
            {
                Err(self.reject_unsupported_on_esp(
                    "long_term_governed_evidence",
                    "long_term_governed_evidence",
                    "write.long_term_governed_evidence",
                ))
            }
            _ => Ok(()),
        }
    }

    #[inline(never)]
    pub fn write(&self, request: MemoryWriteRequest) -> Result<MemoryWriteReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.reject_unsupported_write_request_on_esp(&request)?;
        self.ensure_visible("write", self.capabilities.write)?;
        validate_public_memory_write_authority(&request)?;
        let mut request = request;
        if let Some(names) = &self.config.names {
            names.bind_write(self, &mut request)?;
        }
        let _guard = self.config.store.transcript_guard()?;
        let budget_report_id = self.shared_runtime_budget().report_id.clone();
        self.execute_write_inner(request, None, budget_report_id)
            .map(|(rep, _)| rep)
    }

    #[inline(never)]
    pub fn write_operation(
        &self,
        operation_id: impl Into<String>,
        request: MemoryWriteRequest,
    ) -> Result<MemoryMutationExecution<MemoryWriteReport>> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.reject_unsupported_write_request_on_esp(&request)?;
        self.ensure_visible("write_operation", self.capabilities.write)?;
        validate_public_memory_write_authority(&request)?;
        let mut request = request;
        if let Some(names) = &self.config.names {
            names.bind_write(self, &mut request)?;
        }
        let _guard = self.config.store.transcript_guard()?;
        let op_id = operation_id.into();
        let identity = self.mounted_operation_identity(
            &op_id,
            &self.config.subject_id,
            &self.config.scoped_runtime.actor_subject_id,
            MemoryMutationOperationKind::Write,
        )?;
        let intent_digest = self.fact_intent_digest(&request)?;
        if let Some(existing) = self.config.store.read_mor_receipt(&identity)? {
            if existing.intent_digest != intent_digest {
                return Err(Error::conflict(
                    "memory_mutation_operation_conflict",
                    "operation_id reused with different payload",
                ));
            }
            return Ok(MemoryMutationExecution::Replayed { receipt: existing });
        }
        let budget_report_id = self.shared_runtime_budget().report_id.clone();
        let (report, receipt) =
            self.execute_write_inner(request, Some((identity, intent_digest)), budget_report_id)?;
        match receipt {
            Some(receipt) => Ok(MemoryMutationExecution::Committed { report, receipt }),
            None => Ok(MemoryMutationExecution::Rejected { report }),
        }
    }

    #[inline(never)]
    fn extract_write_drafts_and_deletes(
        &self,
        request: MemoryWriteRequest,
        now: u64,
    ) -> Result<(
        Vec<LongTermMemoryDraft>,
        Vec<bm_core::memory::LongTermMemorySlot>,
    )> {
        let mut drafts = Vec::new();
        let mut delete_topics = Vec::new();
        match request {
            MemoryWriteRequest::GovernedEvidenceDocuments { .. } => {
                return Err(Error::capability_unavailable(
                    "evidence_document_write",
                    "evidence_document_write",
                    bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
                ));
            }
            MemoryWriteRequest::LongTermExtraction { extraction } => {
                drafts.extend(extraction.upserts);
                delete_topics.extend(extraction.deletes);
            }
            MemoryWriteRequest::Candidates { candidates } => {
                for cand in candidates {
                    if let Some(j) = &cand.semantic_judgment {
                        if j.decision != MemoryCandidateSemanticDecision::Accept {
                            continue;
                        }
                    }
                    let target = cand.governed_target().unwrap_or(&cand.target);
                    let MemoryCandidateTarget::LongTermMemory { kind, topic } = target else {
                        continue;
                    };
                    let MemoryCandidateContent::Text {
                        topic: c_topic,
                        body,
                        keywords,
                    } = &cand.content
                    else {
                        continue;
                    };
                    let final_topic = if !c_topic.trim().is_empty() {
                        c_topic.clone()
                    } else {
                        topic.clone()
                    };
                    drafts.push(LongTermMemoryDraft {
                        kind: kind.clone(),
                        topic: final_topic,
                        content: body.clone(),
                        keywords: keywords.clone(),
                        privacy: cand.privacy,
                        source_chat_id: Some(self.config.scope.chat_id.clone()),
                        source_type: Some(LongTermMemorySourceType::ManualTool),
                        source_scope: Some(LongTermMemorySourceScope::User),
                        subject_visibility: match cand.long_term_subject_visibility {
                            Some(policy) => policy,
                            None => self.config.fact_partition.visibility(),
                        },
                        provenance: LongTermMemoryProvenance {
                            source_authority: cand.authority,
                            semantic_judgment_source: cand
                                .semantic_judgment
                                .as_ref()
                                .map(|j| j.source)
                                .or(Some(MemorySemanticJudgmentSource::RuntimeGate)),
                        },
                        confidence: Some(LongTermMemoryConfidence::High),
                        freshness: Some(LongTermMemoryFreshness::Stable),
                        stale_hint: Some(LongTermMemoryStaleHint::None),
                        supporting_citations: cand.evidence_refs.clone(),
                        canonical_entities: cand.canonical_entities.clone(),
                        evidence_count: Some(cand.evidence_refs.len().max(1) as u32),
                        observed_at: Some(now),
                        source_revision: Some(1),
                        governed_evidence_refs: cand.governed_evidence_refs.clone(),
                    });
                }
            }
        }
        Ok((drafts, delete_topics))
    }

    #[inline(never)]
    fn execute_write_inner(
        &self,
        request: MemoryWriteRequest,
        mor: Option<(MemoryMutationOperationIdentity, String)>,
        budget_report_id: String,
    ) -> Result<(MemoryWriteReport, Option<MemoryMutationReceipt>)> {
        let now = self.config.clock.now_secs().max(1);
        let (drafts, delete_topics) = self.extract_write_drafts_and_deletes(request, now)?;
        if drafts
            .iter()
            .any(|draft| !draft.governed_evidence_refs.is_empty())
        {
            return Err(Error::capability_unavailable(
                "long_term_governed_evidence",
                "long_term_governed_evidence",
                bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
            ));
        }
        let mut records = Vec::new();
        let mut changed = 0usize;
        let mut batch_revs = std::collections::BTreeMap::new();
        for draft in &drafts {
            if draft.topic.trim().is_empty() || draft.content.trim().is_empty() {
                continue;
            }
            if draft.source_type == Some(LongTermMemorySourceType::Conversation)
                || draft
                    .supporting_citations
                    .iter()
                    .map(String::as_str)
                    .chain(draft.canonical_entities.iter().flat_map(|entity| {
                        entity
                            .evidence_refs
                            .iter()
                            .map(|reference| reference.source_ref.as_str())
                    }))
                    .any(|citation| citation.trim_start().starts_with("transcript:"))
            {
                return Err(Error::config_code(
                    "long_term_memory",
                    "trusted_transcript_source_required",
                ));
            }
            let entry = self.draft_to_entry_with_batch(
                &self.config.fact_partition,
                draft,
                now,
                &mut batch_revs,
            )?;
            let key = self.ltm_key(&entry.id);
            records.push(CompactEspStore::put_json_serialized(NS_LTM, &key, &*entry)?);
            records.push(CompactMutation::DeleteJson {
                namespace: NS_LTM_TOMB.to_owned(),
                key: self.ltm_tomb_key(&entry.id),
            });
            changed += 1;
        }
        for slot in &delete_topics {
            if slot.scope.as_deref() != Some(self.config.fact_partition.scope.as_ref()) {
                return Err(Error::config_code(
                    "long_term_memory",
                    "delete_scope_not_authorized",
                ));
            }
            let Some(id) = slot.stable_id() else {
                continue;
            };
            let key = self.ltm_key(&id);
            let can_delete = if batch_revs.contains_key(&id) {
                true
            } else if let Some(entry) = self
                .config
                .store
                .get_json_boxed::<LongTermMemoryEntry>(NS_LTM, &key)?
            {
                self.visible_fact(&key, &entry)?
            } else {
                false
            };
            if can_delete {
                records.push(CompactMutation::DeleteJson {
                    namespace: NS_LTM.to_owned(),
                    key,
                });
                changed += 1;
            }
        }
        let tx_id = format!(
            "sha256:{:x}",
            Sha256::digest(format!("write-{now}-{changed}").as_bytes())
        );
        let mut receipt_out = None;
        if let Some((identity, intent_digest)) = mor {
            let eff = if changed > 0 {
                MemoryMutationEffect::Changed
            } else {
                MemoryMutationEffect::Noop
            };
            let receipt = MemoryMutationReceipt::new(
                identity.clone(),
                intent_digest,
                &tx_id,
                &tx_id,
                eff,
                changed,
                now,
            )?;
            records.push(CompactEspStore::build_mor_record(&identity, &receipt)?);
            receipt_out = Some(receipt);
        }
        let mut event_ids = Vec::new();
        if !records.is_empty() {
            let ev = self.make_store_event(
                "ltm-write",
                MemoryStoreEventKind::MemoryWrite,
                NS_LTM,
                "batch",
            );
            event_ids.push(ev.event_id.clone());
            self.config
                .store
                .commit_records(&tx_id, records, vec![ev])?;
        }
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            if changed > 0 {
                RuntimeLifecycleEffect::RecordOperatorAction
            } else {
                RuntimeLifecycleEffect::Noop
            },
            changed > 0,
            "memory_write_completed",
        );
        let tx_rep = MemoryWriteTransactionReport {
            transaction_id: tx_id,
            operation: "memory.write".to_owned(),
            planned_mutations: changed,
            committed_mutations: changed,
            event_ids,
            budget_report: StoreMutationBudgetReport {
                admission_report_id: budget_report_id,
                ..StoreMutationBudgetReport::default()
            },
            changed_count: changed,
            partial_write: false,
            mutation_receipt: receipt_out.clone(),
            mutation_replayed: false,
        };
        Ok((
            MemoryWriteReport {
                accepted: true,
                changed,
                operation: "write",
                reason: "committed".to_owned(),
                lifecycle_report,
                transaction: Some(tx_rep),
                semantic_governance: None,
                shared_fact_governance: None,
                evidence_documents: None,
            },
            receipt_out,
        ))
    }

    pub fn list_long_term_memory(
        &self,
        request: MemoryLongTermListRequest,
    ) -> Result<MemoryLongTermListReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(
            "list_long_term_memory",
            self.capabilities.long_term_control_inspect,
        )?;
        let _guard = self.config.store.transcript_guard()?;
        let prefix = self.ltm_prefix();
        let rows: Vec<(String, LongTermMemoryEntry)> =
            self.config.store.list_json_prefix(NS_LTM, &prefix, 256)?;
        let mut entries = Vec::new();
        for (key, entry) in rows {
            if self.visible_fact(&key, &entry)? {
                entries.push(entry);
            }
        }
        let filtered = request
            .query
            .filter_sort_all_entries(entries, self.config.clock.now_secs());
        let total_visible = filtered.len();
        let records = filtered
            .into_iter()
            .take(request.limit.clamp(1, 128))
            .map(|record| MemoryLongTermRecordReport {
                evidence_summary: format!("evidence_count={}", record.evidence_count),
                transcript_refs: record.transcript_sources.clone(),
                record,
                tombstoned: false,
            })
            .collect();
        Ok(MemoryLongTermListReport {
            records,
            next_cursor: None,
            total_visible,
            view: request.view,
        })
    }

    pub fn get_long_term_memory(
        &self,
        request: MemoryLongTermDetailRequest,
    ) -> Result<MemoryLongTermDetailReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(
            "get_long_term_memory",
            self.capabilities.long_term_control_inspect,
        )?;
        let _guard = self.config.store.transcript_guard()?;
        let Some(id) = request.target.exact_record_id() else {
            return Ok(MemoryLongTermDetailReport {
                record: None,
                revisions: Vec::new(),
                tombstone: None,
                transcript_refs: Vec::new(),
                view: request.view,
            });
        };
        let key = self.ltm_key(&id);
        let record = match self
            .config
            .store
            .get_json::<LongTermMemoryEntry>(NS_LTM, &key)?
        {
            Some(entry) if self.visible_fact(&key, &entry)? => Some(entry),
            _ => None,
        };
        let tombstone: Option<LongTermMemoryTombstone> = self
            .config
            .store
            .get_json(NS_LTM_TOMB, &self.ltm_tomb_key(&id))?;
        let tombstone = match tombstone {
            Some(tomb)
                if tomb.record_id == id
                    && tomb.memory_space_id == self.config.memory_space_id
                    && tomb.permits_chat(&self.config.scope.chat_id)
                    && self.config.fact_partition.permits(&tomb.subject_visibility) =>
            {
                tomb.validate_contract()?;
                Some(tomb)
            }
            _ => None,
        };
        let transcript_refs = record
            .as_ref()
            .map(|r| r.transcript_sources.clone())
            .unwrap_or_default();
        Ok(MemoryLongTermDetailReport {
            record,
            revisions: Vec::new(),
            tombstone,
            transcript_refs,
            view: request.view,
        })
    }

    #[inline(never)]
    pub fn mutate_long_term_memory(
        &self,
        request: MemoryLongTermMutationRequest,
    ) -> Result<MemoryLongTermMutationReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        if matches!(
            request.operation,
            MemoryLongTermMutation::ForgetByQuery { .. }
        ) {
            return Err(self.reject_unsupported_on_esp(
                "memory_capability_gate",
                "mutate_long_term_memory.bulk_forget",
                "mutate_long_term_memory.bulk_forget",
            ));
        }
        self.ensure_visible(
            "mutate_long_term_memory",
            self.capabilities.long_term_control_mutation,
        )?;
        let _guard = self.config.store.transcript_guard()?;
        let mut request = request;
        if let Some(names) = &self.config.names {
            names.bind_control(self, &mut request.operation)?;
        }
        self.apply_fact_control(request, None)
    }

    #[inline(never)]
    fn apply_fact_control(
        &self,
        request: MemoryLongTermMutationRequest,
        receipt: Option<&MemoryMutationReceipt>,
    ) -> Result<MemoryLongTermMutationReport> {
        if matches!(
            request.operation,
            MemoryLongTermMutation::ForgetByQuery { .. }
        ) {
            self.ensure_visible(
                "mutate_long_term_memory.bulk_forget",
                self.capabilities.long_term_control_bulk_forget,
            )?;
        }
        let now = self.config.clock.now_secs().max(1);
        let target_id = match &request.operation {
            MemoryLongTermMutation::Correct { target, .. }
            | MemoryLongTermMutation::Supersede { target, .. }
            | MemoryLongTermMutation::Delete { target }
            | MemoryLongTermMutation::MarkStale { target, .. }
            | MemoryLongTermMutation::ChangeScope { target, .. }
            | MemoryLongTermMutation::ChangePrivacy { target, .. } => target.exact_record_id(),
            MemoryLongTermMutation::Invalidate { contract } => contract.target.exact_record_id(),
            MemoryLongTermMutation::ForgetByQuery { .. } => None,
        };
        let existing = match &target_id {
            Some(id) => self
                .config
                .store
                .get_json_boxed::<LongTermMemoryEntry>(NS_LTM, &self.ltm_key(id))?,
            None => None,
        };
        let existing = match (existing, target_id) {
            (Some(entry), Some(id)) if self.visible_fact(&self.ltm_key(&id), &entry)? => {
                Some(entry)
            }
            _ => None,
        };
        let Some(mut cur) = existing else {
            return Ok(
                *self.build_not_found_ltm_mutation_report(request.dry_run, request.mode_input)
            );
        };
        let prev_rev = cur.owner_revision;
        let owner_digest = bm_core::compact_runtime::digest::digest_json_single(cur.as_ref())
            .map_err(|error| Error::config("long_term_control_owner_digest", error.to_string()))?;
        let owner_digest = bm_core::compact_runtime::digest::encode_hex_32(&owner_digest);
        let prev_digest = format!("sha256:{owner_digest}");
        let mut records = Vec::new();
        let mut tombstones = Vec::new();
        let mut new_rev = None;
        let mut new_digest = None;
        match &request.operation {
            MemoryLongTermMutation::Delete { .. } | MemoryLongTermMutation::Invalidate { .. } => {
                let tomb_id = format!("tomb-{}", cur.id);
                let tomb = LongTermMemoryTombstone {
                    schema_version: LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
                    tombstone_id: tomb_id.clone(),
                    record_id: cur.id.clone(),
                    operation: LongTermControlOperation::Delete,
                    last_owner_revision: prev_rev,
                    last_source_revision: cur.source_revision,
                    previous_digest: owner_digest,
                    source_scope: bm_core::memory::LongTermTombstoneScope::from_entry(
                        &cur,
                        &self.config.memory_space_id,
                    )?,
                    subject_visibility: cur.subject_visibility.clone(),
                    reason: request.reason.clone(),
                    factual_owner_id: self.config.memory_space_id.clone(),
                    actor_subject_id: Some(self.config.scoped_runtime.actor_subject_id.clone()),
                    memory_space_id: self.config.memory_space_id.clone(),
                    created_at: now,
                };
                tomb.validate_contract()?;
                if !request.dry_run {
                    records.push(CompactMutation::DeleteJson {
                        namespace: NS_LTM.to_owned(),
                        key: self.ltm_key(&cur.id),
                    });
                    records.push(CompactEspStore::put_json_serialized(
                        NS_LTM_TOMB,
                        &self.ltm_tomb_key(&cur.id),
                        &tomb,
                    )?);
                }
                tombstones.push(MemoryLongTermTombstoneRef {
                    record_id: cur.id.clone(),
                    tombstone_id: tomb_id,
                    operation: LongTermControlOperation::Delete,
                    last_owner_revision: prev_rev,
                    last_source_revision: cur.source_revision,
                });
            }
            MemoryLongTermMutation::MarkStale { stale_hint, .. } => {
                cur.stale_hint = *stale_hint;
                cur.owner_revision = prev_rev + 1;
                cur.updated_at = now;
                new_rev = Some(cur.owner_revision);
                let d = format!(
                    "sha256:{:x}",
                    Sha256::digest(
                        bm_core::compact_runtime::json::to_vec(&cur).unwrap_or_default()
                    )
                );
                new_digest = Some(d);
                if !request.dry_run {
                    records.push(CompactEspStore::put_json_serialized(
                        NS_LTM,
                        &self.ltm_key(&cur.id),
                        &cur,
                    )?);
                }
            }
            MemoryLongTermMutation::Correct { replacement, .. }
            | MemoryLongTermMutation::Supersede { replacement, .. } => {
                let normalized = replacement.normalized().ok_or_else(|| {
                    Error::invalid_input(
                        "long_term_memory",
                        "replacement draft failed canonical normalization",
                    )
                })?;
                if normalized.subject_visibility != cur.subject_visibility
                    || normalized.privacy != cur.privacy
                    || normalized.stable_id().as_deref() != Some(cur.id.as_str())
                {
                    return Err(Error::invalid_input(
                        "long_term_memory",
                        "replacement slot does not match existing long-term memory identity",
                    ));
                }
                cur.content = normalized.content;
                cur.topic = normalized.topic;
                cur.keywords = normalized.keywords;
                cur.owner_revision = prev_rev + 1;
                cur.updated_at = now;
                new_rev = Some(cur.owner_revision);
                let d = format!(
                    "sha256:{:x}",
                    Sha256::digest(
                        bm_core::compact_runtime::json::to_vec(&cur).unwrap_or_default()
                    )
                );
                new_digest = Some(d);
                if !request.dry_run {
                    records.push(CompactEspStore::put_json_serialized(
                        NS_LTM,
                        &self.ltm_key(&cur.id),
                        &cur,
                    )?);
                }
            }
            MemoryLongTermMutation::ChangeScope {
                source_scope,
                subject_visibility,
                ..
            } => {
                if subject_visibility != &cur.subject_visibility
                    || !source_scope.is_subset_of(cur.source_scope)
                    || !source_scope
                        .permits_chat(cur.source_chat_id.as_deref(), &self.config.scope.chat_id)
                {
                    return Err(Error::config_code(
                        "long_term_memory",
                        "scope_change_requires_authorized_publication",
                    ));
                }
                cur.source_scope = *source_scope;
                cur.owner_revision = prev_rev + 1;
                cur.updated_at = now;
                new_rev = Some(cur.owner_revision);
                let d = format!(
                    "sha256:{:x}",
                    Sha256::digest(
                        bm_core::compact_runtime::json::to_vec(&cur).unwrap_or_default()
                    )
                );
                new_digest = Some(d);
                if !request.dry_run {
                    records.push(CompactEspStore::put_json_serialized(
                        NS_LTM,
                        &self.ltm_key(&cur.id),
                        &cur,
                    )?);
                }
            }
            MemoryLongTermMutation::ChangePrivacy { privacy, .. } => {
                Self::check_privacy_change(cur.privacy, *privacy)?;
                cur.privacy = *privacy;
                cur.owner_revision = prev_rev + 1;
                cur.updated_at = now;
                new_rev = Some(cur.owner_revision);
                let d = format!(
                    "sha256:{:x}",
                    Sha256::digest(
                        bm_core::compact_runtime::json::to_vec(&cur).unwrap_or_default()
                    )
                );
                new_digest = Some(d);
                if !request.dry_run {
                    records.push(CompactEspStore::put_json_serialized(
                        NS_LTM,
                        &self.ltm_key(&cur.id),
                        &cur,
                    )?);
                }
            }
            MemoryLongTermMutation::ForgetByQuery { .. } => {}
        }
        if !records.is_empty() {
            let ev = self.make_store_event(
                "ltm-mut",
                MemoryStoreEventKind::MemoryControl,
                NS_LTM,
                &cur.id,
            );
            let tx_id = if let Some(receipt) = receipt {
                records.push(CompactEspStore::build_mor_record(
                    &receipt.identity,
                    receipt,
                )?);
                receipt.transaction_id.clone()
            } else {
                format!("tx-ltm-mut-{now}")
            };
            self.config
                .store
                .commit_records(&tx_id, records, vec![ev])?;
        }
        Ok(*self.finalize_ltm_mutation_report(
            cur,
            prev_rev,
            prev_digest,
            new_rev,
            new_digest,
            tombstones,
            request.dry_run,
            request.mode_input,
            request.reason,
        ))
    }

    #[inline(never)]
    fn build_not_found_ltm_mutation_report(
        &self,
        dry_run: bool,
        mode_input: RuntimeLifecycleModeInput,
    ) -> Box<MemoryLongTermMutationReport> {
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::SdkCall,
            mode_input,
            RuntimeLifecycleEffect::Noop,
            false,
            "target_not_found",
        );
        let core_report = CoreMemoryLongTermMutationReport {
            accepted: false,
            dry_run,
            operation: "mutate_long_term_memory",
            target_report: MemoryLongTermTargetResolutionReport {
                not_found_count: 1,
                ..Default::default()
            },
            affected_records: Vec::new(),
            affected_facet_docs: Vec::new(),
            tombstones: Vec::new(),
            evidence_refs: Vec::new(),
            transcript_refs: Vec::new(),
            policy_decision: MemoryLongTermControlDecision {
                accepted: false,
                reason: "target_not_found".to_owned(),
                confirmation_token: None,
            },
            projection_impact: MemoryProjectionImpactReport::default(),
            deferred_governance_impact: MemoryDeferredGovernanceImpactReport::default(),
            audit_event_id: None,
            reason: "target_not_found".to_owned(),
        };
        Box::new(MemoryLongTermMutationReport {
            accepted: false,
            dry_run,
            operation: "mutate_long_term_memory",
            target_report: core_report.target_report.clone(),
            affected_records: Vec::new(),
            affected_facet_docs: Vec::new(),
            tombstones: Vec::new(),
            evidence_refs: Vec::new(),
            transcript_refs: Vec::new(),
            policy_decision: core_report.policy_decision.clone(),
            projection_impact: MemoryProjectionImpactReport::default(),
            deferred_governance_impact: MemoryDeferredGovernanceImpactReport::default(),
            lifecycle_report,
            audit_event_id: None,
            reason: "target_not_found".to_owned(),
            core_report,
        })
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn finalize_ltm_mutation_report(
        &self,
        cur: Box<LongTermMemoryEntry>,
        prev_rev: u64,
        prev_digest: String,
        new_rev: Option<u64>,
        new_digest: Option<String>,
        tombstones: Vec<MemoryLongTermTombstoneRef>,
        dry_run: bool,
        mode_input: RuntimeLifecycleModeInput,
        reason: String,
    ) -> Box<MemoryLongTermMutationReport> {
        let target_report = MemoryLongTermTargetResolutionReport {
            resolved_count: 1,
            ambiguous_count: 0,
            not_found_count: 0,
            resolved_record_ids: vec![cur.id.clone()],
        };
        let affected = vec![MemoryLongTermAffectedRecord {
            record_id: cur.id.clone(),
            operation: "mutate".to_owned(),
            previous_owner_revision: prev_rev,
            new_owner_revision: new_rev,
            previous_source_revision: cur.source_revision,
            new_source_revision: cur.source_revision,
            previous_digest: prev_digest,
            new_digest,
        }];
        let decision = MemoryLongTermControlDecision {
            accepted: true,
            reason: reason.clone(),
            confirmation_token: None,
        };
        let impact = MemoryProjectionImpactReport {
            affected_record_ids: vec![cur.id],
            subject_visibility: Some(cur.subject_visibility),
            recall_projection_must_refresh: true,
            notes: Vec::new(),
        };
        let core_report = CoreMemoryLongTermMutationReport {
            accepted: true,
            dry_run,
            operation: "mutate_long_term_memory",
            target_report: target_report.clone(),
            affected_records: affected.clone(),
            affected_facet_docs: Vec::new(),
            tombstones: tombstones.clone(),
            evidence_refs: Vec::new(),
            transcript_refs: Vec::new(),
            policy_decision: decision.clone(),
            projection_impact: impact.clone(),
            deferred_governance_impact: MemoryDeferredGovernanceImpactReport::default(),
            audit_event_id: None,
            reason: reason.clone(),
        };
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::SdkCall,
            mode_input,
            RuntimeLifecycleEffect::RecordOperatorAction,
            !dry_run,
            "long_term_mutated",
        );
        Box::new(MemoryLongTermMutationReport {
            accepted: true,
            dry_run,
            operation: "mutate_long_term_memory",
            target_report,
            affected_records: affected,
            affected_facet_docs: Vec::new(),
            tombstones,
            evidence_refs: Vec::new(),
            transcript_refs: Vec::new(),
            policy_decision: decision,
            projection_impact: impact,
            deferred_governance_impact: MemoryDeferredGovernanceImpactReport::default(),
            lifecycle_report,
            audit_event_id: None,
            reason,
            core_report,
        })
    }

    pub fn mutate_long_term_memory_operation(
        &self,
        operation_id: impl Into<String>,
        request: MemoryLongTermMutationRequest,
    ) -> Result<MemoryMutationExecution<MemoryLongTermMutationReport>> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        if matches!(
            request.operation,
            MemoryLongTermMutation::ForgetByQuery { .. }
        ) {
            return Err(self.reject_unsupported_on_esp(
                "memory_capability_gate",
                "mutate_long_term_memory.bulk_forget",
                "mutate_long_term_memory.bulk_forget",
            ));
        }
        self.ensure_visible(
            "mutate_long_term_memory",
            self.capabilities.long_term_control_mutation,
        )?;
        let _guard = self.config.store.transcript_guard()?;
        let op_id = operation_id.into();
        let mut request = request;
        if let Some(names) = &self.config.names {
            names.bind_control(self, &mut request.operation)?;
        }
        let op_kind = match &request.operation {
            MemoryLongTermMutation::Correct { .. } => LongTermControlOperation::Correct,
            MemoryLongTermMutation::Supersede { .. } => LongTermControlOperation::Supersede,
            MemoryLongTermMutation::Invalidate { .. } => LongTermControlOperation::Invalidate,
            MemoryLongTermMutation::Delete { .. } => LongTermControlOperation::Delete,
            MemoryLongTermMutation::ForgetByQuery { .. } => LongTermControlOperation::ForgetByQuery,
            MemoryLongTermMutation::MarkStale { .. } => LongTermControlOperation::MarkStale,
            MemoryLongTermMutation::ChangeScope { .. } => LongTermControlOperation::ChangeScope,
            MemoryLongTermMutation::ChangePrivacy { .. } => LongTermControlOperation::ChangePrivacy,
        };
        let identity = self.mounted_operation_identity(
            &op_id,
            &self.config.subject_id,
            &self.config.scoped_runtime.actor_subject_id,
            MemoryMutationOperationKind::LongTermControl { operation: op_kind },
        )?;
        let intent_digest = self.fact_intent_digest(&request)?;
        if let Some(existing) = self.config.store.read_mor_receipt(&identity)? {
            if existing.intent_digest != intent_digest {
                return Err(Error::conflict(
                    "memory_mutation_operation_conflict",
                    "operation_id reused with different payload",
                ));
            }
            return Ok(MemoryMutationExecution::Replayed { receipt: existing });
        }
        if request.dry_run {
            return Err(Error::config_code(
                "ltm_mutate_op",
                "dry_run_requires_preview",
            ));
        }
        let now = self.config.clock.now_secs().max(1);
        let tx_id = format!("sha256:{:x}", Sha256::digest(intent_digest.as_bytes()));
        let receipt = MemoryMutationReceipt::new(
            identity.clone(),
            intent_digest,
            &tx_id,
            &tx_id,
            MemoryMutationEffect::Changed,
            1,
            now,
        )?;
        let report = self.apply_fact_control(request, Some(&receipt))?;
        if !report.accepted {
            return Ok(MemoryMutationExecution::Rejected { report });
        }
        Ok(MemoryMutationExecution::Committed { report, receipt })
    }

    pub fn list_memory_governance_policies(
        &self,
        _request: MemoryLongTermPolicyListRequest,
    ) -> Result<MemoryLongTermPolicyListReport> {
        self.ensure_visible(
            "list_memory_governance_policies",
            self.capabilities.long_term_control_policy,
        )?;
        Err(Error::capability_unavailable(
            "long_term_policy",
            "list_memory_governance_policies",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
        ))
    }

    pub fn get_memory_governance_policy(
        &self,
        _request: MemoryLongTermPolicyDetailRequest,
    ) -> Result<MemoryLongTermPolicyDetailReport> {
        self.ensure_visible(
            "get_memory_governance_policy",
            self.capabilities.long_term_control_policy,
        )?;
        Err(Error::capability_unavailable(
            "long_term_policy",
            "get_memory_governance_policy",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
        ))
    }

    pub fn mutate_memory_governance_policy(
        &self,
        _operation_id: impl Into<String>,
        _request: MemoryLongTermPolicyRequest,
    ) -> Result<MemoryMutationExecution<MemoryGovernancePolicyMutationReport>> {
        self.ensure_visible(
            "mutate_memory_governance_policy",
            self.capabilities.long_term_control_policy,
        )?;
        Err(Error::capability_unavailable(
            "long_term_policy",
            "mutate_memory_governance_policy",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
        ))
    }

    pub fn read_governed_evidence_documents(
        &self,
        _request: MemoryEvidenceDocumentReadRequest,
    ) -> Result<MemoryEvidenceDocumentReadReport> {
        Err(self.reject_unsupported_on_esp(
            "evidence_document_inspect",
            "evidence_document.inspect",
            "evidence_document.inspect",
        ))
    }

    pub fn list_evidence_documents(
        &self,
        _request: crate::MemoryEvidenceDocumentListRequest,
    ) -> Result<crate::MemoryEvidenceDocumentListReport> {
        Err(self.reject_unsupported_on_esp(
            "evidence_document_list",
            "evidence_document.list",
            "evidence_document.list",
        ))
    }

    pub fn replace_logical_evidence_document(
        &self,
        _request: crate::MemoryLogicalEvidenceDocumentReplaceRequest,
    ) -> Result<crate::MemoryLogicalEvidenceDocumentReplaceReport> {
        Err(self.reject_unsupported_on_esp(
            "evidence_document_replace_logical",
            "evidence_document.replace_logical",
            "evidence_document.replace_logical",
        ))
    }

    pub fn reconcile_stale_evidence_dependents(
        &self,
        _request: crate::MemoryEvidenceDependentReconcileRequest,
    ) -> Result<crate::MemoryEvidenceDependentReconcileReport> {
        Err(self.reject_unsupported_on_esp(
            "evidence_dependent_reconcile",
            "maintain.evidence_dependents",
            "maintain.evidence_dependents",
        ))
    }

    pub fn list_memory_graph(
        &self,
        _request: crate::MemoryGraphListRequest,
    ) -> Result<crate::MemoryGraphListReport> {
        self.ensure_visible("memory_graph.list", self.capabilities.memory_graph_inspect)?;
        Err(Error::capability_unavailable(
            "memory_graph.list",
            "memory_graph.list",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
        ))
    }

    pub fn write_temporal_memory_graph(
        &self,
        _request: TemporalMemoryGraphWriteRequest,
    ) -> Result<TemporalMemoryGraphMutationReport> {
        Err(self.reject_unsupported_on_esp(
            "temporal_memory_graph_write",
            "write.memory_graph",
            "write.memory_graph",
        ))
    }

    pub fn run_graph_integrity_maintenance(
        &self,
        _request: MemoryGraphIntegrityMaintenanceRequest,
    ) -> Result<MemoryGraphIntegrityMaintenanceReport> {
        Err(self.reject_unsupported_on_esp(
            "maintain_memory_graph",
            "maintain.memory_graph",
            "maintain.memory_graph",
        ))
    }
}

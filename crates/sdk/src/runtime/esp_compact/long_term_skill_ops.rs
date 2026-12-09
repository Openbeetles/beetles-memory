//! Compact Long-Term Memory, Candidate Write & `RuntimeSkill` Operations for `target-esp`.

use bm_core::memory::{
    validate_write_candidate_identities, LongTermControlOperation, LongTermMemoryConfidence,
    LongTermMemoryDraft, LongTermMemoryEntry, LongTermMemoryFreshness, LongTermMemoryProvenance,
    LongTermMemorySourceScope, LongTermMemorySourceType, LongTermMemoryStaleHint,
    LongTermMemoryTombstone, MemoryCandidateContent, MemoryCandidateSemanticDecision,
    MemoryCandidateTarget, MemoryDeferredGovernanceImpactReport, MemoryLongTermAffectedRecord,
    MemoryLongTermControlDecision, MemoryLongTermMutation,
    MemoryLongTermMutationReport as CoreMemoryLongTermMutationReport, MemoryLongTermRecordReport,
    MemoryLongTermTargetResolutionReport, MemoryLongTermTombstoneRef, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryMutationReceipt,
    MemoryProjectionImpactReport, MemorySemanticJudgmentSource, MemorySubjectVisibilityPolicy,
    ProceduralLearningReadAvailabilityV1, LONG_TERM_CONTROL_SCHEMA_VERSION,
};
use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleModeInput, RuntimeLifecycleOperation,
    RuntimeLifecycleTrigger,
};
use bm_core::skills::{
    RuntimeSkillAvailability, RuntimeSkillLifecycleState, RuntimeSkillOwnerLocator,
    RuntimeSkillOwnerRecord,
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
    ProceduralLearningErrorKeyV1, ProceduralLearningSdkError,
    ProceduralLearningSdkErrorDisposition, ProceduralLearningSdkOperation,
    RuntimeSkillDetailReport, RuntimeSkillDetailRequest, RuntimeSkillEditRequest,
    RuntimeSkillListReport, RuntimeSkillListRequest, RuntimeSkillMutationReport,
    RuntimeSkillRetireRequest, RuntimeSkillSetEnabledRequest, RuntimeSkillSummary,
    TemporalMemoryGraphMutationReport, TemporalMemoryGraphWriteRequest,
};
use crate::store_internal::event::MemoryStoreEventKind;
use crate::store_internal::mutation::StoreMutationBudgetReport;

use super::store::CompactEspStore;
use super::MemoryRuntime;

pub(super) const NS_LTM: &str = "ltm";
pub(super) const NS_LTM_TOMB: &str = "ltm_tomb";
pub(super) const NS_RSKILL: &str = "rskill";

fn validate_public_write_authority(request: &MemoryWriteRequest) -> Result<()> {
    if let MemoryWriteRequest::Candidates { candidates } = request {
        validate_write_candidate_identities(candidates)?;
    }
    let asserts_proc = match request {
        MemoryWriteRequest::Candidates { candidates } => candidates.iter().any(|c| {
            matches!(c.target, MemoryCandidateTarget::ProceduralMemory { .. })
                || c.governed_target()
                    .is_some_and(|t| matches!(t, MemoryCandidateTarget::ProceduralMemory { .. }))
                || matches!(c.content, MemoryCandidateContent::RuntimeSkill { .. })
        }),
        MemoryWriteRequest::LongTermExtraction { extraction } => {
            !extraction.skill_writes.is_empty()
        }
        MemoryWriteRequest::GovernedEvidenceDocuments { .. } => false,
    };
    if asserts_proc {
        return Err(Error::Other {
            stage: "public_memory_write_authority",
            source: Box::new(ProceduralLearningSdkError {
                operation: ProceduralLearningSdkOperation::WriteIntent,
                key: ProceduralLearningErrorKeyV1::TransitionRequiresGovernance,
                disposition: ProceduralLearningSdkErrorDisposition::AuthorityRejected,
            }),
        });
    }
    Ok(())
}

impl MemoryRuntime {
    pub(super) fn ltm_key(&self, record_id: &str) -> String {
        format!("ltm:{}:{record_id}", self.config.memory_space_id)
    }

    pub(super) fn ltm_tomb_key(&self, record_id: &str) -> String {
        format!("tomb:{}:{record_id}", self.config.memory_space_id)
    }

    pub(super) fn rskill_key(&self, locator: &RuntimeSkillOwnerLocator) -> String {
        let scope_tag = match locator.owning_scope() {
            bm_core::skills::RuntimeSkillOwningScope::SharedProgram => "shared",
            bm_core::skills::RuntimeSkillOwningScope::Subject { mounted_subject_id } => {
                mounted_subject_id.as_str()
            }
        };
        format!(
            "rsk:{}:{}:{}",
            self.config.memory_space_id,
            scope_tag,
            locator.owner_id()
        )
    }

    pub(super) fn draft_to_entry(
        &self,
        draft: &LongTermMemoryDraft,
        now_secs: u64,
    ) -> LongTermMemoryEntry {
        let topic_trim = draft.topic.trim();
        let id_hash = format!(
            "{:x}",
            Sha256::digest(format!("{:?}:{topic_trim}", draft.kind).as_bytes())
        );
        let id = format!("ltm-{}", &id_hash[..20]);
        let existing: Option<LongTermMemoryEntry> = self
            .config
            .store
            .get_json(NS_LTM, &self.ltm_key(&id))
            .ok()
            .flatten();
        let prev_rev = existing.as_ref().map_or(0, |e| e.owner_revision);
        let created_at = existing.as_ref().map_or(now_secs, |e| e.created_at);
        LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,
            id,
            kind: draft.kind.clone(),
            topic: topic_trim.to_owned(),
            content: draft.content.trim().to_owned(),
            keywords: draft.keywords.clone(),
            privacy: draft.privacy,
            source_chat_id: draft
                .source_chat_id
                .clone()
                .or_else(|| Some(self.config.scope.chat_id.clone())),
            source_type: draft
                .source_type
                .unwrap_or(LongTermMemorySourceType::ManualTool),
            source_scope: draft
                .source_scope
                .unwrap_or(LongTermMemorySourceScope::User),
            subject_visibility: draft.subject_visibility.clone(),
            provenance: draft.provenance.clone(),
            confidence: draft.confidence.unwrap_or(LongTermMemoryConfidence::High),
            freshness: draft.freshness.unwrap_or(LongTermMemoryFreshness::Stable),
            stale_hint: draft.stale_hint.unwrap_or(LongTermMemoryStaleHint::None),
            supporting_citations: draft.supporting_citations.clone(),
            canonical_entities: draft.canonical_entities.clone(),
            evidence_count: draft.evidence_count.unwrap_or(1),
            created_at,
            updated_at: now_secs,
            observed_at: draft.observed_at.unwrap_or(now_secs),
            last_confirmed_at: Some(now_secs),
            source_revision: draft.source_revision,
            owner_revision: prev_rev.saturating_add(1),
            last_used_at: 0,
        }
    }

    #[inline(never)]
    pub fn write(&self, request: MemoryWriteRequest) -> Result<MemoryWriteReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("write", self.capabilities.write)?;
        validate_public_write_authority(&request)?;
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
        self.ensure_visible("write_operation", self.capabilities.write)?;
        validate_public_write_authority(&request)?;
        let op_id = operation_id.into();
        let identity = MemoryMutationOperationIdentity::new(
            &op_id,
            &self.config.memory_space_id,
            &self.config.subject_id,
            &self.config.subject_id,
            MemoryMutationOperationKind::Write,
        )?;
        let req_bytes = bm_core::compact_runtime::json::to_vec(&request)
            .map_err(|e| Error::config("write_operation", e.to_string()))?;
        let intent_digest = format!("sha256:{:x}", Sha256::digest(&req_bytes));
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
                return Err(Error::config_code(
                    "evidence_document_write",
                    "unsupported_plane_on_esp",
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
                        subject_visibility: cand
                            .long_term_subject_visibility
                            .clone()
                            .unwrap_or(MemorySubjectVisibilityPolicy::AllSubjects),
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
            return Err(Error::config_code(
                "long_term_governed_evidence",
                "unsupported_plane_on_esp",
            ));
        }
        let mut records = Vec::new();
        let mut changed = 0usize;
        for draft in &drafts {
            if draft.topic.trim().is_empty() || draft.content.trim().is_empty() {
                continue;
            }
            let entry = self.draft_to_entry(draft, now);
            let key = self.ltm_key(&entry.id);
            records.push(CompactEspStore::put_json_serialized(NS_LTM, &key, &entry)?);
            records.push(CompactMutation::DeleteJson {
                namespace: NS_LTM_TOMB.to_owned(),
                key: self.ltm_tomb_key(&entry.id),
            });
            changed += 1;
        }
        if !delete_topics.is_empty() {
            let prefix = format!("ltm:{}:", self.config.memory_space_id);
            let existing: Vec<(String, LongTermMemoryEntry)> =
                self.config.store.list_json_prefix(NS_LTM, &prefix, 256)?;
            for (k, entry) in existing {
                if delete_topics
                    .iter()
                    .any(|slot| slot.kind == entry.kind && slot.topic == entry.topic)
                {
                    records.push(CompactMutation::DeleteJson {
                        namespace: NS_LTM.to_owned(),
                        key: k,
                    });
                    changed += 1;
                }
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
        let prefix = format!("ltm:{}:", self.config.memory_space_id);
        let rows: Vec<(String, LongTermMemoryEntry)> =
            self.config.store.list_json_prefix(NS_LTM, &prefix, 256)?;
        let mut entries = Vec::new();
        for (_, entry) in rows {
            if self
                .config
                .store
                .get_raw(NS_LTM_TOMB, &self.ltm_tomb_key(&entry.id))?
                .is_some()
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
            entries.push(entry);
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
        let Some(id) = request.target.exact_record_id() else {
            return Ok(MemoryLongTermDetailReport {
                record: None,
                revisions: Vec::new(),
                tombstone: None,
                transcript_refs: Vec::new(),
                view: request.view,
            });
        };
        let record: Option<LongTermMemoryEntry> =
            self.config.store.get_json(NS_LTM, &self.ltm_key(&id))?;
        let tombstone: Option<LongTermMemoryTombstone> = self
            .config
            .store
            .get_json(NS_LTM_TOMB, &self.ltm_tomb_key(&id))?;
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
        self.ensure_visible(
            "mutate_long_term_memory",
            self.capabilities.long_term_control_mutation,
        )?;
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
        let Some(mut cur) = existing else {
            return Ok(
                *self.build_not_found_ltm_mutation_report(request.dry_run, request.mode_input)
            );
        };
        let prev_rev = cur.owner_revision;
        let prev_digest = format!(
            "sha256:{:x}",
            Sha256::digest(bm_core::compact_runtime::json::to_vec(&cur).unwrap_or_default())
        );
        let mut records = Vec::new();
        let mut tombstones = Vec::new();
        let mut new_rev = None;
        let mut new_digest = None;
        match &request.operation {
            MemoryLongTermMutation::Delete { .. } | MemoryLongTermMutation::Invalidate { .. } => {
                let tomb_id = format!("tomb-{}", cur.id);
                let tomb = LongTermMemoryTombstone {
                    schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
                    tombstone_id: tomb_id.clone(),
                    record_id: cur.id.clone(),
                    operation: LongTermControlOperation::Delete,
                    last_owner_revision: prev_rev,
                    last_source_revision: cur.source_revision,
                    previous_digest: prev_digest.clone(),
                    subject_visibility: cur.subject_visibility.clone(),
                    reason: request.reason.clone(),
                    factual_owner_id: self.config.memory_space_id.clone(),
                    actor_subject_id: Some(self.config.subject_id.clone()),
                    memory_space_id: self.config.memory_space_id.clone(),
                    created_at: now,
                };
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
                cur.content = replacement.content.trim().to_owned();
                cur.topic = replacement.topic.trim().to_owned();
                cur.keywords = replacement.keywords.clone();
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
                cur.source_scope = *source_scope;
                cur.subject_visibility = subject_visibility.clone();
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
            self.config
                .store
                .commit_records(&format!("tx-ltm-mut-{now}"), records, vec![ev])?;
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
            subject_visibility: cur.subject_visibility,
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
        let op_id = operation_id.into();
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
        let identity = MemoryMutationOperationIdentity::new(
            &op_id,
            &self.config.memory_space_id,
            &self.config.subject_id,
            &self.config.subject_id,
            MemoryMutationOperationKind::LongTermControl { operation: op_kind },
        )?;
        let req_bytes = bm_core::compact_runtime::json::to_vec(&request)
            .map_err(|e| Error::config("ltm_mutate_op", e.to_string()))?;
        let intent_digest = format!("sha256:{:x}", Sha256::digest(&req_bytes));
        if let Some(existing) = self.config.store.read_mor_receipt(&identity)? {
            if existing.intent_digest != intent_digest {
                return Err(Error::conflict(
                    "memory_mutation_operation_conflict",
                    "operation_id reused with different payload",
                ));
            }
            return Ok(MemoryMutationExecution::Replayed { receipt: existing });
        }
        let report = self.mutate_long_term_memory(request)?;
        if !report.accepted {
            return Ok(MemoryMutationExecution::Rejected { report });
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
        let rec = CompactEspStore::build_mor_record(&identity, &receipt)?;
        self.config
            .store
            .commit_records(&tx_id, vec![rec], Vec::new())?;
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
        Err(Error::config_code(
            "long_term_policy",
            "forbidden_by_profile",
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
        Err(Error::config_code(
            "long_term_policy",
            "forbidden_by_profile",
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
        Err(Error::config_code(
            "long_term_policy",
            "forbidden_by_profile",
        ))
    }

    fn summary_from_rskill(
        locator: RuntimeSkillOwnerLocator,
        rec: &RuntimeSkillOwnerRecord,
    ) -> RuntimeSkillSummary {
        RuntimeSkillSummary {
            locator,
            owner_id: rec.owner_ref.owner_id.clone(),
            title: rec.procedural_content.title.clone(),
            topic: rec.procedural_content.topic.clone(),
            status: format!("{:?}", rec.lifecycle.state).to_ascii_lowercase(),
            enabled: rec.lifecycle.availability == RuntimeSkillAvailability::Enabled,
            quality_score: None,
            use_count: rec.lifecycle.usage_outcome.observation_count,
            validated_success_count: rec.lifecycle.usage_outcome.succeeded_count,
            mismatch_count: rec.lifecycle.usage_outcome.mismatch_count,
            revision_pending: false,
            updated_at: rec.lifecycle.updated_at,
            last_used_at: rec.lifecycle.usage_outcome.last_outcome_at,
        }
    }

    pub fn list_runtime_skills(
        &self,
        request: RuntimeSkillListRequest,
    ) -> Result<RuntimeSkillListReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let prefix = format!("rsk:{}:", self.config.memory_space_id);
        let rows: Vec<(String, RuntimeSkillOwnerRecord)> = self
            .config
            .store
            .list_json_prefix(NS_RSKILL, &prefix, 128)?;
        let mut skills = Vec::new();
        let mut active = 0usize;
        let mut disabled = 0usize;
        for (_, rec) in rows {
            if rec.owning_scope != request.owning_scope {
                continue;
            }
            if !request.include_retired
                && rec.lifecycle.state == RuntimeSkillLifecycleState::Retired
            {
                continue;
            }
            let is_enabled = rec.lifecycle.availability == RuntimeSkillAvailability::Enabled;
            if is_enabled {
                active += 1;
            } else {
                disabled += 1;
                if !request.include_disabled {
                    continue;
                }
            }
            let loc = RuntimeSkillOwnerLocator::from_record(&rec);
            skills.push(Self::summary_from_rskill(loc, &rec));
        }
        let total = active + disabled;
        skills.truncate(request.limit.clamp(1, 64));
        Ok(RuntimeSkillListReport {
            read_availability: ProceduralLearningReadAvailabilityV1::Ready,
            total: Some(total),
            active: Some(active),
            disabled: Some(disabled),
            runtime_skills: Some(skills.len()),
            skills,
        })
    }

    pub fn get_runtime_skill(
        &self,
        request: RuntimeSkillDetailRequest,
    ) -> Result<RuntimeSkillDetailReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let rec: RuntimeSkillOwnerRecord = self
            .config
            .store
            .get_json(NS_RSKILL, &self.rskill_key(&request.locator))?
            .ok_or_else(|| Error::not_found("runtime_skill", "runtime skill not found"))?;
        let raw_content =
            bm_core::compact_runtime::json::to_string(&rec.procedural_content).unwrap_or_default();
        Ok(RuntimeSkillDetailReport {
            summary: Self::summary_from_rskill(request.locator, &rec),
            summary_text: rec.procedural_content.summary,
            procedure_text: rec.procedural_content.procedure,
            raw_content,
            citations: Vec::new(),
            source_chat_id: None,
            lineage: Vec::new(),
            strategy_diffs: Vec::new(),
            last_outcome_note: String::new(),
        })
    }

    pub fn edit_runtime_skill(
        &self,
        request: RuntimeSkillEditRequest,
    ) -> Result<RuntimeSkillMutationReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("edit_runtime_skill", self.capabilities.write)?;
        let key = self.rskill_key(&request.locator);
        let mut rec: RuntimeSkillOwnerRecord = self
            .config
            .store
            .get_json(NS_RSKILL, &key)?
            .ok_or_else(|| Error::not_found("runtime_skill", "runtime skill not found"))?;
        rec.procedural_content.title = request.title;
        rec.procedural_content.topic = request.topic;
        rec.procedural_content.summary = request.summary;
        rec.procedural_content.procedure = request.procedure;
        rec.owner_revision = rec.owner_revision.saturating_add(1);
        rec.lifecycle.updated_at = request.observed_at.max(rec.lifecycle.updated_at);
        let put = CompactEspStore::put_json_serialized(NS_RSKILL, &key, &rec)?;
        self.config.store.commit_records(
            &format!("tx-rsk-edit-{}", rec.owner_revision),
            vec![put],
            Vec::new(),
        )?;
        Ok(RuntimeSkillMutationReport {
            accepted: true,
            changed: true,
            previous_locator: request.locator.clone(),
            current_locator: request.locator,
            owner_id: rec.owner_ref.owner_id,
            operation: "edit_runtime_skill",
            reason: request.edit_reason,
        })
    }

    pub fn set_runtime_skill_enabled(
        &self,
        request: RuntimeSkillSetEnabledRequest,
    ) -> Result<RuntimeSkillMutationReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("set_runtime_skill_enabled", self.capabilities.write)?;
        let key = self.rskill_key(&request.locator);
        let mut rec: RuntimeSkillOwnerRecord = self
            .config
            .store
            .get_json(NS_RSKILL, &key)?
            .ok_or_else(|| Error::not_found("runtime_skill", "runtime skill not found"))?;
        rec.lifecycle.availability = if request.enabled {
            RuntimeSkillAvailability::Enabled
        } else {
            RuntimeSkillAvailability::Disabled
        };
        rec.owner_revision = rec.owner_revision.saturating_add(1);
        rec.lifecycle.updated_at = request.observed_at.max(rec.lifecycle.updated_at);
        let put = CompactEspStore::put_json_serialized(NS_RSKILL, &key, &rec)?;
        self.config.store.commit_records(
            &format!("tx-rsk-en-{}", rec.owner_revision),
            vec![put],
            Vec::new(),
        )?;
        Ok(RuntimeSkillMutationReport {
            accepted: true,
            changed: true,
            previous_locator: request.locator.clone(),
            current_locator: request.locator,
            owner_id: rec.owner_ref.owner_id,
            operation: "set_runtime_skill_enabled",
            reason: "updated".to_owned(),
        })
    }

    pub fn retire_runtime_skill(
        &self,
        request: RuntimeSkillRetireRequest,
    ) -> Result<RuntimeSkillMutationReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("retire_runtime_skill", self.capabilities.write)?;
        let key = self.rskill_key(&request.locator);
        let mut rec: RuntimeSkillOwnerRecord = self
            .config
            .store
            .get_json(NS_RSKILL, &key)?
            .ok_or_else(|| Error::not_found("runtime_skill", "runtime skill not found"))?;
        rec.lifecycle.state = RuntimeSkillLifecycleState::Retired;
        rec.lifecycle.availability = RuntimeSkillAvailability::Disabled;
        rec.owner_revision = rec.owner_revision.saturating_add(1);
        rec.lifecycle.updated_at = request.observed_at.max(rec.lifecycle.updated_at);
        let put = CompactEspStore::put_json_serialized(NS_RSKILL, &key, &rec)?;
        self.config.store.commit_records(
            &format!("tx-rsk-ret-{}", rec.owner_revision),
            vec![put],
            Vec::new(),
        )?;
        Ok(RuntimeSkillMutationReport {
            accepted: true,
            changed: true,
            previous_locator: request.locator.clone(),
            current_locator: request.locator,
            owner_id: rec.owner_ref.owner_id,
            operation: "retire_runtime_skill",
            reason: "retired".to_owned(),
        })
    }

    pub fn read_governed_evidence_documents(
        &self,
        _request: MemoryEvidenceDocumentReadRequest,
    ) -> Result<MemoryEvidenceDocumentReadReport> {
        self.ensure_visible("evidence_document.inspect", self.capabilities.recall)?;
        Err(Error::config_code(
            "evidence_document_inspect",
            "unsupported_plane_on_esp",
        ))
    }

    pub fn list_evidence_documents(
        &self,
        _request: crate::MemoryEvidenceDocumentListRequest,
    ) -> Result<crate::MemoryEvidenceDocumentListReport> {
        self.ensure_visible("evidence_document.list", self.capabilities.recall)?;
        Err(Error::config_code(
            "evidence_document_list",
            "unsupported_plane_on_esp",
        ))
    }

    pub fn replace_logical_evidence_document(
        &self,
        _request: crate::MemoryLogicalEvidenceDocumentReplaceRequest,
    ) -> Result<crate::MemoryLogicalEvidenceDocumentReplaceReport> {
        self.ensure_visible("write", self.capabilities.write)?;
        Err(Error::config_code(
            "evidence_document_replace_logical",
            "unsupported_plane_on_esp",
        ))
    }

    pub fn reconcile_stale_evidence_dependents(
        &self,
        _request: crate::MemoryEvidenceDependentReconcileRequest,
    ) -> Result<crate::MemoryEvidenceDependentReconcileReport> {
        self.ensure_visible(
            "maintain.evidence_dependents",
            self.capabilities.maintenance,
        )?;
        Err(Error::config_code(
            "evidence_dependent_reconcile",
            "unsupported_plane_on_esp",
        ))
    }

    pub fn write_temporal_memory_graph(
        &self,
        _request: TemporalMemoryGraphWriteRequest,
    ) -> Result<TemporalMemoryGraphMutationReport> {
        self.ensure_visible("write.memory_graph", self.capabilities.write)?;
        Err(Error::config_code(
            "temporal_memory_graph_write",
            "unsupported_plane_on_esp",
        ))
    }

    pub fn run_graph_integrity_maintenance(
        &self,
        _request: MemoryGraphIntegrityMaintenanceRequest,
    ) -> Result<MemoryGraphIntegrityMaintenanceReport> {
        self.ensure_visible("maintain.memory_graph", self.capabilities.maintenance)?;
        Err(Error::config_code(
            "maintain_memory_graph",
            "unsupported_plane_on_esp",
        ))
    }
}

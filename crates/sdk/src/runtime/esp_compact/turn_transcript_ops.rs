//! Compact Turn Commit, Transcript Replay & `SoulPulseV1` L0 Intake for `target-esp`.

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    assess_soul_pulse_signals, canonical_turn_learning_digest, CanonicalTurnDelta,
    CommittedSessionMessage, ConversationCatalogEntry, ConversationCatalogPage, ConversationKey,
    HostOpaqueRef, MemoryTurnDeliveryStatus, PostTurnGovernanceExecutionBindingV1,
    PostTurnGovernanceIdentityV2, PostTurnGovernanceJob, PostTurnGovernancePrivacyAuthorityV1,
    PostTurnLearningEvidenceV3, PostTurnPrivateGardenReport, PostTurnSemanticGovernanceReport,
    ProceduralFeedbackAuthorityV2, ProceduralLearningReadAvailabilityV1,
    ProceduralProducerRevisionRefV1, RedactedTranscriptSlice, SelfRuntimeJobPayload,
    SelfRuntimeTrigger, SessionTurnCommitReport, TranscriptCatalogLifecycle,
    TranscriptCommitReport, TranscriptLifecycleReport, TranscriptLifecycleState,
    TranscriptRepairReport, TranscriptTimelineAnchor, TranscriptTimelinePage, TranscriptTurnRecord,
    POST_TURN_GOVERNANCE_PRIVACY_AUTHORITY_SCHEMA_VERSION,
    POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
};
use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleModeInput, RuntimeLifecycleOperation,
    RuntimeLifecycleTrigger,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::ops::{
    MemoryConsolidationReport, MemoryConsolidationState, MemoryConversationListReport,
    MemoryConversationListRequest, MemoryProceduralLearningIntentReport,
    MemoryTranscriptActivityReport, MemoryTranscriptActivityRequest,
    MemoryTranscriptAttrWriteReport, MemoryTranscriptAttrWriteRequest,
    MemoryTranscriptCommitReport, MemoryTranscriptCommitRequest, MemoryTranscriptExportReport,
    MemoryTranscriptExportRequest, MemoryTranscriptLifecycleReport,
    MemoryTranscriptLifecycleRequest, MemoryTranscriptRepairReport, MemoryTranscriptRepairRequest,
    MemoryTranscriptReplayReport, MemoryTranscriptReplayRequest, MemoryTranscriptSearchReport,
    MemoryTranscriptSearchRequest, MemoryTranscriptTimelineReport, MemoryTranscriptTimelineRequest,
    MemoryTurnFinalizeReport, MemoryTurnFinalizeRequest, ProceduralLearningErrorKeyV1,
    ProceduralLearningSdkError, ProceduralLearningSdkErrorDisposition,
    ProceduralLearningSdkOperation,
};
use crate::store_internal::event::{MemoryStoreEvent, MemoryStoreEventKind};

use super::governance_maint::NS_GOV_JOB;
use super::soul_ops::NS_SOUL_INWARD;
use super::store::CompactEspStore;
use super::MemoryRuntime;

pub(super) const NS_TX_TURN: &str = "tx_turn";
pub(super) const NS_TX_CONV: &str = "tx_conv";
pub(super) const NS_TX_ATTR: &str = "tx_attr";
pub(super) const NS_SESS_SUM: &str = "sess_sum";

fn proc_err(op: ProceduralLearningSdkOperation, key: ProceduralLearningErrorKeyV1) -> Error {
    use ProceduralLearningErrorKeyV1 as K;
    use ProceduralLearningSdkErrorDisposition as D;
    let disposition = match key {
        K::RepairRequired => D::RepairRequired,
        K::ProducerAuthorityDenied
        | K::ProducerAuthorityRequired
        | K::ConfirmationAuthorityInvalid => D::AuthorityRejected,
        K::EvidenceConflict => D::ExpectedStateConflict,
        K::BudgetExceeded => D::CapacityRejected,
        K::StoreUnavailable => D::StoreCommitRejected,
        _ => D::ContractRejected,
    };
    Error::Other {
        stage: "post_turn_learning_evidence",
        source: Box::new(ProceduralLearningSdkError {
            operation: op,
            key,
            disposition,
        }),
    }
}

struct CommitTurnCoreOutcome {
    key: ConversationKey,
    turn_id: String,
    sequence: u64,
    tx_digest: String,
    session_commit: SessionTurnCommitReport,
    tx_rep: TranscriptCommitReport,
    changed: bool,
    staged_records: Vec<crate::store_internal::embedded_wal::EmbeddedRedoRecord>,
    staged_events: Vec<MemoryStoreEvent>,
}

impl MemoryRuntime {
    pub(super) fn tx_turn_key(key: &ConversationKey, turn_id: &str) -> String {
        format!(
            "trn:{}:{}:{}:{}",
            key.memory_space_id, key.channel_id, key.conversation_id, turn_id
        )
    }

    pub(super) fn tx_conv_key(key: &ConversationKey) -> String {
        format!(
            "cnv:{}:{}:{}",
            key.memory_space_id, key.channel_id, key.conversation_id
        )
    }

    #[inline(never)]
    pub(super) fn list_conversation_turns(
        &self,
        key: &ConversationKey,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        let prefix = format!(
            "trn:{}:{}:{}:",
            key.memory_space_id, key.channel_id, key.conversation_id
        );
        let mut rows: Vec<(String, Box<TranscriptTurnRecord>)> =
            self.list_stored_turns(&prefix, 256)?;
        rows.compact_sort_by(|a, b| a.1.sequence.cmp(&b.1.sequence));
        Ok(Self::unbox_sorted_turns(rows))
    }

    #[inline(never)]
    fn unbox_sorted_turns(
        rows: Vec<(String, Box<TranscriptTurnRecord>)>,
    ) -> Vec<TranscriptTurnRecord> {
        rows.into_iter().map(|(_, r)| *r).collect()
    }

    fn build_session_commit_report(
        chat_id: &str,
        before_count: usize,
        record: &TranscriptTurnRecord,
    ) -> SessionTurnCommitReport {
        let mut committed_messages = Vec::new();
        for m in &record.input_messages {
            committed_messages.push(CommittedSessionMessage {
                message_id: m.message_id.clone(),
                role: m.role.clone(),
                authority: m.authority,
                content_chars: m.content.chars().count(),
                content_bytes: m.content.len(),
                observed_at: m.observed_at,
                created_at: m.created_at,
                speaker_id: m.actor.speaker_id.clone(),
                speaker_kind: m.actor.speaker_kind.clone(),
            });
        }
        for a in &record.assistant_messages {
            committed_messages.push(CommittedSessionMessage {
                message_id: a.message.message_id.clone(),
                role: a.message.role.clone(),
                authority: a.message.authority,
                content_chars: a.message.content.chars().count(),
                content_bytes: a.message.content.len(),
                observed_at: a.message.observed_at,
                created_at: a.message.created_at,
                speaker_id: a.message.actor.speaker_id.clone(),
                speaker_kind: a.message.actor.speaker_kind.clone(),
            });
        }
        let after_count = before_count.saturating_add(committed_messages.len());
        SessionTurnCommitReport {
            attempted: true,
            committed: true,
            chat_id: chat_id.to_owned(),
            before_count,
            after_count,
            committed_messages,
            skipped_reason: None,
        }
    }

    pub(super) fn build_catalog_entry<'a>(
        key: &ConversationKey,
        turns: impl Iterator<Item = &'a TranscriptTurnRecord>,
        total_len: usize,
    ) -> ConversationCatalogEntry {
        let mut visible_turn_count = 0u64;
        let mut visible_message_count = 0u64;
        let mut first_obs: Option<u64> = None;
        let mut last_obs: Option<u64> = None;
        let mut all_archived = total_len > 0;
        for t in turns {
            if t.lifecycle_state == TranscriptLifecycleState::RawDeleted {
                continue;
            }
            if t.lifecycle_state != TranscriptLifecycleState::Archived {
                all_archived = false;
            }
            visible_turn_count += 1;
            visible_message_count += (t.input_messages.len() + t.assistant_messages.len()) as u64;
            first_obs = Some(first_obs.map_or(t.created_at, |v| v.min(t.created_at)));
            last_obs = Some(last_obs.map_or(t.created_at, |v| v.max(t.created_at)));
        }
        let head_rev = total_len as u64;
        ConversationCatalogEntry {
            key: key.clone(),
            visible_turn_count,
            visible_message_count,
            first_visible_observed_at: first_obs,
            last_visible_observed_at: last_obs,
            archived: all_archived && visible_turn_count > 0,
            head_revision: head_rev,
            head_digest: format!("sha256:{:x}", Sha256::digest(head_rev.to_be_bytes())),
        }
    }

    #[inline(never)]
    pub(super) fn verify_and_build_learning_evidence(
        &self,
        request: &MemoryTurnFinalizeRequest,
    ) -> Result<Box<PostTurnLearningEvidenceV3>> {
        use ProceduralLearningErrorKeyV1 as K;
        let op = ProceduralLearningSdkOperation::FinalizeTurn;
        let input = &request.learning;
        if input.has_authorized_content()
            || !input.agent_tool_feedback.is_empty()
            || (input.has_signed_turn_context()
                && !self
                    .capabilities
                    .procedural_learning
                    .selection_receipt
                    .visible)
        {
            return Err(proc_err(op, K::CapabilityUnavailable));
        }
        if !input.validate_production_contract() {
            return Err(proc_err(op, K::EvidenceConflict));
        }
        if input.human_confirmation_operation_id.is_some() {
            return Err(proc_err(op, K::ConfirmationAuthorityInvalid));
        }
        let conv_id = request
            .turn
            .conversation
            .conversation_id
            .as_deref()
            .unwrap_or(request.turn.conversation.chat_id.as_str())
            .to_owned();
        if request.turn.subject != self.config.subject_id
            || request.turn.conversation.channel != self.config.scope.channel
            || request.turn.conversation.chat_id != self.config.scope.chat_id
            || !self.procedural_subject_active()
        {
            return Err(proc_err(op, K::ScopeMismatch));
        }
        let mut evidence = Box::new(PostTurnLearningEvidenceV3 {
            schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
            memory_space_id: self.config.memory_space_id.clone(),
            mounted_subject_id: self.config.subject_id.clone(),
            conversation_id: conv_id.clone(),
            turn_id: request.turn.turn_id.clone(),
            canonical_turn_digest: canonical_turn_learning_digest(&request.turn)?,
            tool_call_count: input.tool_call_count,
            selection_receipt: input.selection_receipt.clone(),
            runtime_skill_feedback: Vec::new(),
            agent_skill_feedback: Vec::new(),
            task_learning_feedback: Vec::new(),
            agent_tool_feedback: Vec::new(),
            method_learning_inputs: Vec::new(),
            method_adoptions: Vec::new(),
            method_task_evaluations: Vec::new(),
            submitted_input_commitment: None,
            authority: ProceduralFeedbackAuthorityV2::Empty,
            learning_evidence_digest: String::new(),
        });
        evidence.learning_evidence_digest = evidence.canonical_digest()?;
        if !evidence.validate_contract() {
            return Err(proc_err(op, K::ReceiptInvalid));
        }
        self.verify_evidence_selection_receipt(&evidence, request, &conv_id)?;
        if input.tool_call_count as usize != request.turn.tool_observations.len() {
            return Err(proc_err(op, K::EvidenceConflict));
        }
        Ok(evidence)
    }

    #[inline(never)]
    fn verify_evidence_selection_receipt(
        &self,
        evidence: &PostTurnLearningEvidenceV3,
        request: &MemoryTurnFinalizeRequest,
        conv_id: &str,
    ) -> Result<()> {
        use ProceduralLearningErrorKeyV1 as K;
        let op = ProceduralLearningSdkOperation::FinalizeTurn;
        let Some(receipt) = &evidence.selection_receipt else {
            return Ok(());
        };
        self.config
            .store
            .verify_procedural_selection_receipt(receipt)
            .map_err(|_| proc_err(op, K::ReceiptInvalid))?;
        if receipt.identity.memory_space_id != evidence.memory_space_id
            || receipt.identity.mounted_subject_id != evidence.mounted_subject_id
            || receipt.identity.channel != request.turn.conversation.channel
            || receipt.identity.chat_id != request.turn.conversation.chat_id
            || receipt.identity.conversation_id != conv_id
            || receipt.identity.turn_id != evidence.turn_id
            || receipt.applicability != self.procedural_applicability_for_conversation(conv_id)?
        {
            return Err(proc_err(op, K::ScopeMismatch));
        }
        let now = self.config.clock.now_secs();
        if receipt.issued_at > now
            || now >= receipt.expires_at
            || receipt.expires_at.saturating_sub(receipt.issued_at) != 86_400
        {
            return Err(proc_err(op, K::ReceiptInvalid));
        }
        Ok(())
    }

    #[inline(never)]
    fn commit_turn_core(
        &self,
        delta: &CanonicalTurnDelta,
        host_refs: Vec<HostOpaqueRef>,
        learning_evidence: Option<Box<PostTurnLearningEvidenceV3>>,
        defer_commit: bool,
    ) -> Result<Box<CommitTurnCoreOutcome>> {
        let key = ConversationKey::from_delta(&self.config.memory_space_id, delta)?;
        let turns = self.list_conversation_turns(&key)?;
        let before_msgs: usize = turns
            .iter()
            .map(|t| t.input_messages.len() + t.assistant_messages.len())
            .sum();
        if let Some(existing) = turns.iter().find(|t| t.turn_id == delta.turn_id) {
            let sess = Self::build_session_commit_report(
                &delta.conversation.chat_id,
                before_msgs,
                existing,
            );
            let tx_bytes = bm_core::compact_runtime::json::to_vec(existing).unwrap_or_default();
            let tx_digest = format!("sha256:{:x}", Sha256::digest(&tx_bytes));
            let tx_rep = TranscriptCommitReport {
                key: key.clone(),
                turn_id: existing.turn_id.clone(),
                sequence: existing.sequence,
                committed: false,
                before_count: turns.len(),
                after_count: turns.len(),
                skipped_reason: Some("duplicate_turn_id".to_owned()),
            };
            return Ok(Box::new(CommitTurnCoreOutcome {
                key,
                turn_id: existing.turn_id.clone(),
                sequence: existing.sequence,
                tx_digest,
                session_commit: sess,
                tx_rep,
                changed: false,
                staged_records: Vec::new(),
                staged_events: Vec::new(),
            }));
        }
        let now = self.config.clock.now_secs().max(1);
        let next_seq = turns.last().map_or(1, |t| t.sequence.saturating_add(1));
        let record = Self::build_turn_record_boxed(
            &key,
            next_seq,
            delta,
            host_refs,
            learning_evidence,
            now,
        )?;
        let sess =
            Self::build_session_commit_report(&delta.conversation.chat_id, before_msgs, &record);
        let before_turns = turns.len();
        let after_turns = before_turns + 1;
        let cat = Self::build_catalog_entry(
            &key,
            turns.iter().chain(std::iter::once(&*record)),
            after_turns,
        );
        let turn_id = record.turn_id.clone();
        let (tx_digest, staged_records, staged_events) =
            self.stage_or_persist_turn_and_catalog(&key, &record, &cat, defer_commit)?;
        let tx_rep = TranscriptCommitReport {
            key: key.clone(),
            turn_id: turn_id.clone(),
            sequence: next_seq,
            committed: true,
            before_count: before_turns,
            after_count: after_turns,
            skipped_reason: None,
        };
        Ok(Box::new(CommitTurnCoreOutcome {
            key,
            turn_id,
            sequence: next_seq,
            tx_digest,
            session_commit: sess,
            tx_rep,
            changed: true,
            staged_records,
            staged_events,
        }))
    }

    #[inline(never)]
    pub(super) fn build_turn_record_boxed(
        key: &ConversationKey,
        next_seq: u64,
        delta: &CanonicalTurnDelta,
        host_refs: Vec<HostOpaqueRef>,
        learning_evidence: Option<Box<PostTurnLearningEvidenceV3>>,
        now: u64,
    ) -> Result<Box<TranscriptTurnRecord>> {
        super::compact_turn_doc::build_turn_record_from_delta_boxed(
            key,
            next_seq,
            delta,
            host_refs,
            learning_evidence,
            now,
        )
    }

    #[inline(never)]
    fn stage_or_persist_turn_and_catalog(
        &self,
        key: &ConversationKey,
        record: &TranscriptTurnRecord,
        cat: &ConversationCatalogEntry,
        defer_commit: bool,
    ) -> Result<(
        String,
        Vec<crate::store_internal::embedded_wal::EmbeddedRedoRecord>,
        Vec<MemoryStoreEvent>,
    )> {
        let tkey = Self::tx_turn_key(key, &record.turn_id);
        let ckey = Self::tx_conv_key(key);
        let r1 = super::compact_turn_doc::put_turn_record_serialized(&tkey, record)?;
        let tx_digest = match &r1 {
            crate::store_internal::embedded_wal::EmbeddedRedoRecord::PutJson {
                raw_json, ..
            } => {
                format!("sha256:{:x}", Sha256::digest(raw_json))
            }
            _ => String::new(),
        };
        let r2 = CompactEspStore::put_json_serialized(NS_TX_CONV, &ckey, cat)?;
        let ev = self.make_store_event(
            "tx-commit",
            MemoryStoreEventKind::MemoryWrite,
            NS_TX_TURN,
            &tkey,
        );
        if defer_commit {
            return Ok((tx_digest, vec![r1, r2], vec![ev]));
        }
        self.config.store.commit_records(
            &format!("tx-turn-{}", record.turn_id),
            vec![r1, r2],
            vec![ev],
        )?;
        *self
            .last_conversation_id
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(key.conversation_id.clone());
        Ok((tx_digest, Vec::new(), Vec::new()))
    }

    #[inline(never)]
    pub fn commit_transcript(
        &self,
        request: MemoryTranscriptCommitRequest,
    ) -> Result<MemoryTranscriptCommitReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("commit_transcript", self.capabilities.write)?;
        let committed = self.commit_turn_core(&request.turn, request.host_refs, None, false)?;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            if committed.changed {
                RuntimeLifecycleEffect::RecordOperatorAction
            } else {
                RuntimeLifecycleEffect::Noop
            },
            committed.changed,
            "transcript_committed",
        );
        Ok(MemoryTranscriptCommitReport {
            key: committed.key,
            session_commit: committed.session_commit,
            transcript_commit: Some(committed.tx_rep),
            lifecycle_report,
        })
    }

    #[inline(never)]
    pub fn finalize_turn(
        &self,
        request: MemoryTurnFinalizeRequest,
    ) -> Result<MemoryTurnFinalizeReport> {
        self.finalize_turn_ref(&request)
    }

    #[inline(never)]
    fn finalize_turn_ref(
        &self,
        request: &MemoryTurnFinalizeRequest,
    ) -> Result<MemoryTurnFinalizeReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("finalize_turn", self.capabilities.write)?;
        let evidence = self.verify_and_build_learning_evidence(request)?;
        let mut committed =
            self.commit_turn_core(&request.turn, Vec::new(), Some(evidence), true)?;
        let tx_digest = std::mem::take(&mut committed.tx_digest);
        let staged_records = std::mem::take(&mut committed.staged_records);
        let staged_events = std::mem::take(&mut committed.staged_events);
        let consolidation = self.run_finalize_l0_and_enqueue(
            request,
            &committed.key,
            &committed.turn_id,
            committed.sequence,
            tx_digest,
            staged_records,
            staged_events,
        )?;
        if committed.changed {
            *self
                .last_conversation_id
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(committed.key.conversation_id.clone());
        }
        self.notify_wake_sinks();
        Ok(self.assemble_finalize_report(committed, consolidation, request.mode_input))
    }

    #[inline(never)]
    fn assemble_finalize_report(
        &self,
        committed: Box<CommitTurnCoreOutcome>,
        consolidation: MemoryConsolidationReport,
        mode_input: RuntimeLifecycleModeInput,
    ) -> MemoryTurnFinalizeReport {
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::SdkCall,
            mode_input,
            RuntimeLifecycleEffect::RecordOperatorAction,
            true,
            "turn_finalized",
        );
        MemoryTurnFinalizeReport {
            session_commit: committed.session_commit,
            transcript_commit: Some(committed.tx_rep),
            maintenance: None,
            private_garden_self_work: PostTurnPrivateGardenReport::skipped(
                "deferred_to_learning_engine",
            ),
            semantic_governance: PostTurnSemanticGovernanceReport::skipped(
                "deferred_to_learning_engine",
            ),
            memory_consolidation: consolidation,
            procedural_learning: MemoryProceduralLearningIntentReport {
                state: MemoryConsolidationState::NotScheduled,
                job_id: None,
                reason: "procedural_worker_disabled_on_esp".to_owned(),
            },
            lifecycle_report,
        }
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn run_finalize_l0_and_enqueue(
        &self,
        request: &MemoryTurnFinalizeRequest,
        key: &ConversationKey,
        turn_id: &str,
        sequence: u64,
        tx_digest: String,
        mut follow_records: Vec<crate::store_internal::embedded_wal::EmbeddedRedoRecord>,
        staged_events: Vec<MemoryStoreEvent>,
    ) -> Result<MemoryConsolidationReport> {
        let now = self.config.clock.now_secs().max(1);
        follow_records.push(self.build_l0_inward_redo_record(request, now)?);
        if let Some(pulse) = self.distill_esp_pulse_for_turn(key, &request.turn, sequence, now) {
            if let Some(swc_rec) = self.build_swc_redo_for_pulses(vec![pulse])? {
                follow_records.push(swc_rec);
            }
        }
        let consolidation = if request.turn.delivery_status == MemoryTurnDeliveryStatus::Delivered {
            let (job_rec, jid) = self
                .build_delivered_gov_job_record(request, key, turn_id, sequence, tx_digest, now)?;
            follow_records.push(job_rec);
            MemoryConsolidationReport {
                state: MemoryConsolidationState::Queued,
                job_id: Some(jid),
                reason: "queued_for_post_turn_governance".to_owned(),
            }
        } else {
            MemoryConsolidationReport {
                state: MemoryConsolidationState::NotScheduled,
                job_id: None,
                reason: "turn_not_delivered".to_owned(),
            }
        };
        self.config.store.commit_records(
            &format!("tx-finalize-{turn_id}"),
            follow_records,
            staged_events,
        )?;
        Ok(consolidation)
    }

    #[inline(never)]
    pub(super) fn build_l0_inward_redo_record(
        &self,
        request: &MemoryTurnFinalizeRequest,
        now: u64,
    ) -> Result<crate::store_internal::embedded_wal::EmbeddedRedoRecord> {
        let user_text: String = request
            .turn
            .input_messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let reply_text: String = request
            .turn
            .assistant_messages
            .iter()
            .map(|a| a.message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let payload = SelfRuntimeJobPayload {
            trigger: SelfRuntimeTrigger::PostReply,
            user_content: user_text,
            reply_content: reply_text,
            source_channel: request.turn.conversation.channel.clone(),
            tool_calls: request.learning.tool_call_count,
            external_content_used: request.turn.external_content_used,
            now_secs: now,
            user_local_time: None,
        };
        let mut inward = self.load_soul_inward()?;
        let signal = assess_soul_pulse_signals(&payload, false, None, None, None);
        inward.pulse_state.last_l0_pulse_at = now;
        if signal.is_substantive_turn {
            inward.pulse_state.substantive_turns_since_l1 = inward
                .pulse_state
                .substantive_turns_since_l1
                .saturating_add(1);
            let mut sc = inward.self_continuity.take().unwrap_or_default();
            sc.last_user_turn_at = now;
            sc.last_user_chat_id = request.turn.conversation.chat_id.clone();
            sc.last_user_channel = payload.source_channel;
            sc.updated_at = now;
            inward.self_continuity = Some(sc);
        }
        CompactEspStore::put_json_serialized(NS_SOUL_INWARD, &self.soul_inward_key(), &*inward)
    }

    #[inline(never)]
    fn build_gov_job_authority_digests(
        &self,
    ) -> (
        PostTurnGovernanceExecutionBindingV1,
        String,
        PostTurnGovernancePrivacyAuthorityV1,
    ) {
        let exec_binding = self
            .governance_current_binding
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or(PostTurnGovernanceExecutionBindingV1::Unbound);
        let rb_digest = format!(
            "sha256:{:x}",
            Sha256::digest(self.config.subject_id.as_bytes())
        );
        let priv_bytes = format!(
            "{}:{}:{}",
            self.config.privacy_policy.prompt_projection_allowed,
            self.config.privacy_policy.private_plane_projection_allowed,
            self.config
                .privacy_policy
                .governance_model_disclosure_allowed
        );
        let priv_auth = PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: POST_TURN_GOVERNANCE_PRIVACY_AUTHORITY_SCHEMA_VERSION,
            exact_policy_digest: format!("sha256:{:x}", Sha256::digest(priv_bytes.as_bytes())),
        };
        (exec_binding, rb_digest, priv_auth)
    }

    #[inline(never)]
    pub(super) fn build_delivered_gov_job_record(
        &self,
        request: &MemoryTurnFinalizeRequest,
        key: &ConversationKey,
        turn_id: &str,
        sequence: u64,
        tx_digest: String,
        now: u64,
    ) -> Result<(
        crate::store_internal::embedded_wal::EmbeddedRedoRecord,
        String,
    )> {
        let job =
            self.create_pending_gov_job_boxed(request, key, turn_id, sequence, tx_digest, now)?;
        let jid = job.job_id.clone();
        let rec = CompactEspStore::put_json_serialized(NS_GOV_JOB, &jid, &*job)?;
        Ok((rec, jid))
    }

    #[inline(never)]
    fn create_pending_gov_job_boxed(
        &self,
        request: &MemoryTurnFinalizeRequest,
        key: &ConversationKey,
        turn_id: &str,
        sequence: u64,
        tx_digest: String,
        now: u64,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let identity = PostTurnGovernanceIdentityV2::new(
            &self.config.memory_space_id,
            &self.config.subject_id,
            &key.channel_id,
            &request.turn.conversation.chat_id,
            &key.conversation_id,
            turn_id,
        )?;
        let (exec_binding, rb_digest, priv_auth) = self.build_gov_job_authority_digests();
        Ok(Box::new(PostTurnGovernanceJob::pending(
            identity,
            sequence,
            tx_digest,
            rb_digest,
            exec_binding,
            priv_auth,
            request.turn.candidate_ids.clone(),
            request.learning.tool_call_count,
            3,
            now,
        )?))
    }

    pub fn finalize_turn_with_inline_governance(
        &self,
        _http: &mut dyn bm_core::llm::LlmHttpClient,
        _llm: Option<&(dyn bm_core::llm::LlmClient + Send + Sync)>,
        request: MemoryTurnFinalizeRequest,
    ) -> Result<MemoryTurnFinalizeReport> {
        self.finalize_turn(request)
    }

    pub fn replay_transcript(
        &self,
        request: MemoryTranscriptReplayRequest,
    ) -> Result<MemoryTranscriptReplayReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("replay_transcript", self.capabilities.transcript_replay)?;
        let key = ConversationKey::new(
            request.memory_space_id,
            request.channel_id,
            request.conversation_id,
        )?;
        let mut turns = self.list_conversation_turns(&key)?;
        let limit = request.limit.clamp(1, 64);
        let has_more = turns.len() > limit;
        turns.truncate(limit);
        let slice = RedactedTranscriptSlice::from_records(key, request.view, &turns);
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recall,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::Noop,
            false,
            "transcript_replayed",
        );
        Ok(MemoryTranscriptReplayReport {
            slice,
            next_cursor: None,
            has_more,
            lifecycle_report,
        })
    }

    pub fn list_conversations(
        &self,
        request: MemoryConversationListRequest,
    ) -> Result<MemoryConversationListReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("list_conversations", self.capabilities.transcript_replay)?;
        let prefix = match &request.channel_id {
            Some(ch) => format!("cnv:{}:{}:", self.config.memory_space_id, ch),
            None => format!("cnv:{}:", self.config.memory_space_id),
        };
        let rows: Vec<(String, ConversationCatalogEntry)> =
            self.config
                .store
                .list_json_prefix(NS_TX_CONV, &prefix, request.limit.clamp(1, 64))?;
        let mut conversations: Vec<ConversationCatalogEntry> = rows
            .into_iter()
            .map(|(_, e)| e)
            .filter(|e| match request.lifecycle {
                TranscriptCatalogLifecycle::ActiveOnly => !e.archived && e.visible_turn_count > 0,
                TranscriptCatalogLifecycle::ActiveAndArchived => e.visible_turn_count > 0,
            })
            .collect();
        conversations.compact_sort_by(|a, b| {
            b.last_visible_observed_at
                .cmp(&a.last_visible_observed_at)
                .then_with(|| a.key.conversation_id.cmp(&b.key.conversation_id))
        });
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recall,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::Noop,
            false,
            "conversations_listed",
        );
        Ok(MemoryConversationListReport {
            page: ConversationCatalogPage {
                conversations,
                next_cursor: None,
                has_more: false,
            },
            lifecycle_report,
        })
    }

    pub fn query_transcript_timeline(
        &self,
        request: MemoryTranscriptTimelineRequest,
    ) -> Result<MemoryTranscriptTimelineReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(
            "query_transcript_timeline",
            self.capabilities.transcript_replay,
        )?;
        let key = ConversationKey::new(
            self.config.memory_space_id.clone(),
            request.channel_id,
            request.conversation_id,
        )?;
        let all_turns = self.list_conversation_turns(&key)?;
        let head_rev = all_turns.len() as u64;
        let limit = request.limit.clamp(1, 64);
        let slice_turns = match request.anchor {
            TranscriptTimelineAnchor::Latest if all_turns.len() > limit => {
                &all_turns[all_turns.len() - limit..]
            }
            _ => &all_turns[..all_turns.len().min(limit)],
        };
        let slice = RedactedTranscriptSlice::from_records(key.clone(), request.view, slice_turns);
        let head_digest = format!("sha256:{:x}", Sha256::digest(head_rev.to_be_bytes()));
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recall,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::Noop,
            false,
            "timeline_queried",
        );
        Ok(MemoryTranscriptTimelineReport {
            page: TranscriptTimelinePage {
                key,
                head_revision: head_rev,
                head_digest,
                turns: slice.turns,
                older_cursor: None,
                newer_cursor: None,
                has_older: all_turns.len() > slice_turns.len(),
                has_newer: false,
            },
            lifecycle_report,
        })
    }

    pub fn search_transcripts(
        &self,
        _request: MemoryTranscriptSearchRequest,
    ) -> Result<MemoryTranscriptSearchReport> {
        self.ensure_visible("search_transcripts", self.capabilities.transcript_search)?;
        Err(Error::config_code(
            "transcript_search",
            "forbidden_by_profile",
        ))
    }

    pub fn query_transcript_activity(
        &self,
        _request: MemoryTranscriptActivityRequest,
    ) -> Result<MemoryTranscriptActivityReport> {
        self.ensure_visible(
            "query_transcript_activity",
            self.capabilities.transcript_activity,
        )?;
        Err(Error::config_code(
            "transcript_activity",
            "forbidden_by_profile",
        ))
    }

    pub fn record_transcript_attrs(
        &self,
        request: MemoryTranscriptAttrWriteRequest,
    ) -> Result<MemoryTranscriptAttrWriteReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("record_transcript_attrs", self.capabilities.write)?;
        let key = ConversationKey::new(
            request.memory_space_id,
            request.channel_id,
            request.conversation_id,
        )?;
        if !request.dry_run && !request.attrs.is_empty() {
            let akey = format!(
                "att:{}:{}:{}",
                key.memory_space_id, key.channel_id, key.conversation_id
            );
            let rec = CompactEspStore::put_json_serialized(NS_TX_ATTR, &akey, &request.attrs)?;
            self.config.store.commit_records(
                &format!("tx-attr-{}", key.conversation_id),
                vec![rec],
                Vec::new(),
            )?;
        }
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::RecordOperatorAction,
            !request.dry_run,
            "transcript_attrs_recorded",
        );
        Ok(MemoryTranscriptAttrWriteReport {
            key,
            accepted_attrs: request.attrs,
            rejected_attrs: Vec::new(),
            redactions_preview: Vec::new(),
            profile_budget_applied: false,
            audit_event_id: None,
            dry_run: request.dry_run,
            lifecycle_report,
        })
    }

    pub fn export_transcript(
        &self,
        _request: MemoryTranscriptExportRequest,
    ) -> Result<MemoryTranscriptExportReport> {
        self.ensure_visible("export_transcript", self.capabilities.transcript_export)?;
        Err(Error::config_code(
            "transcript_export",
            "forbidden_by_profile",
        ))
    }

    #[inline(never)]
    pub fn request_transcript_lifecycle(
        &self,
        request: MemoryTranscriptLifecycleRequest,
    ) -> Result<MemoryTranscriptLifecycleReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("request_transcript_lifecycle", self.capabilities.write)?;
        let key = ConversationKey::new(
            request.memory_space_id,
            request.channel_id,
            request.conversation_id,
        )?;
        let mut turns = self.list_conversation_turns(&key)?;
        let now = self.config.clock.now_secs().max(1);
        let mut records = Vec::new();
        let mut affected_turn_ids = Vec::new();
        for turn in &mut turns {
            if request
                .turn_id
                .as_ref()
                .is_none_or(|target| target == &turn.turn_id)
            {
                turn.apply_lifecycle_transition(request.transition, now);
                affected_turn_ids.push(turn.turn_id.clone());
                let tkey = Self::tx_turn_key(&key, &turn.turn_id);
                records.push(super::compact_turn_doc::put_turn_record_serialized(
                    &tkey, turn,
                )?);
            }
        }
        if !records.is_empty() {
            if let Some(swc_del) =
                self.build_swc_withdrawal_redo(&key, request.transition, &affected_turn_ids, now)?
            {
                records.push(swc_del);
            }
            let cat = Self::build_catalog_entry(&key, turns.iter(), turns.len());
            records.push(CompactEspStore::put_json_serialized(
                NS_TX_CONV,
                &Self::tx_conv_key(&key),
                &cat,
            )?);
            self.config
                .store
                .commit_records(&format!("tx-lc-{now}"), records, Vec::new())?;
        }
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::RecordOperatorAction,
            !affected_turn_ids.is_empty(),
            "transcript_lifecycle_updated",
        );
        Ok(MemoryTranscriptLifecycleReport {
            transcript: TranscriptLifecycleReport {
                key,
                transition: request.transition,
                affected_turns: affected_turn_ids.len(),
                affected_turn_ids,
                affected_message_ids: Vec::new(),
                affected_host_refs: Vec::new(),
                redacted_host_refs: 0,
                host_ref_redactions: Vec::new(),
                derived_memory_refs: Vec::new(),
                profile_budget_applied: false,
                reason: request.reason,
                requested_by: self.config.subject_id.clone(),
                requested_at: now,
            },
            lifecycle_report,
        })
    }

    pub fn repair_transcript(
        &self,
        request: MemoryTranscriptRepairRequest,
    ) -> Result<MemoryTranscriptRepairReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("repair_transcript", self.capabilities.lifecycle.recover)?;
        let key = ConversationKey::new(
            request.memory_space_id,
            request.channel_id,
            request.conversation_id,
        )?;
        let turns = self.list_conversation_turns(&key)?;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recover,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::Noop,
            false,
            "transcript_checked",
        );
        Ok(MemoryTranscriptRepairReport {
            transcript: TranscriptRepairReport {
                key,
                checked_turns: turns.len(),
                checked_derived_refs: 0,
                checked_attrs: 0,
                issues: Vec::new(),
                profile_budget_applied: false,
                fail_closed: false,
            },
            lifecycle_report,
        })
    }

    pub fn procedural_submission_capability(
        &self,
        _reference: &ProceduralProducerRevisionRefV1,
    ) -> Result<crate::MemoryProceduralSubmissionCapability> {
        Err(proc_err(
            ProceduralLearningSdkOperation::IssueSubmissionCapability,
            ProceduralLearningErrorKeyV1::CapabilityUnavailable,
        ))
    }

    pub fn finalize_turn_with_procedural_evidence(
        &self,
        _capability: &crate::MemoryProceduralSubmissionCapability,
        _request: MemoryTurnFinalizeRequest,
    ) -> Result<MemoryTurnFinalizeReport> {
        Err(proc_err(
            ProceduralLearningSdkOperation::FinalizeTurn,
            ProceduralLearningErrorKeyV1::CapabilityUnavailable,
        ))
    }

    pub fn control_procedural_producer(
        &self,
        _request: crate::MemoryProceduralProducerControlRequest,
    ) -> Result<crate::MemoryProceduralProducerControlReport> {
        Err(proc_err(
            ProceduralLearningSdkOperation::ProducerControl,
            ProceduralLearningErrorKeyV1::CapabilityUnavailable,
        ))
    }

    pub fn discover_method_trials(
        &self,
        _request: crate::MemoryMethodTrialRequest,
    ) -> Result<crate::MemoryMethodTrialReport> {
        self.ensure_visible(
            "method_trial",
            self.capabilities
                .procedural_learning
                .agent_tool_experience_read,
        )?;
        Err(proc_err(
            ProceduralLearningSdkOperation::FinalizeTurn,
            ProceduralLearningErrorKeyV1::CapabilityUnavailable,
        ))
    }

    pub fn procedural_reconciliation_status(
        &self,
        request: crate::MemoryProceduralReconciliationStatusRequest,
    ) -> Result<crate::MemoryProceduralReconciliationStatusReport> {
        if !request
            .authority
            .authorizes(&self.governance_attachment_identity()?)
        {
            return Err(proc_err(
                ProceduralLearningSdkOperation::Status,
                ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
            ));
        }
        Ok(crate::MemoryProceduralReconciliationStatusReport {
            read_availability: ProceduralLearningReadAvailabilityV1::Ready,
            block_reason: None,
            recovery: None,
        })
    }

    pub fn resume_procedural_reconciliation(
        &self,
        _request: crate::MemoryProceduralReconciliationResumeRequest,
    ) -> Result<crate::MemoryProceduralReconciliationResumeReport> {
        Err(proc_err(
            ProceduralLearningSdkOperation::ResumeReconciliation,
            ProceduralLearningErrorKeyV1::CapabilityUnavailable,
        ))
    }
}

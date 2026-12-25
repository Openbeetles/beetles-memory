//! Compact Turn Commit, Transcript Replay & `SoulPulseV1` L0 Intake for `target-esp`.

use bm_core::memory::{
    assess_soul_pulse_signals, canonical_turn_learning_digest,
    prepare_canonical_turn_session_commit, CanonicalTurnDelta, ConversationKey, HostOpaqueRef,
    MemoryTurnDeliveryStatus, PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceIdentityV2,
    PostTurnGovernanceJob, PostTurnGovernancePrivacyAuthorityV1, PostTurnLearningEvidenceV3,
    PostTurnPrivateGardenReport, PostTurnSemanticGovernanceReport, ProceduralFeedbackAuthorityV2,
    ProceduralLearningReadAvailabilityV1, ProceduralProducerRevisionRefV1, SelfRuntimeJobPayload,
    SelfRuntimeTrigger, SessionTurnCommitReport, TranscriptCommitReport, TranscriptLifecycleReport,
    TranscriptRepairReport, TranscriptTurnRecord, MAX_SESSION_ENTRIES,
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

pub(super) fn proc_err(
    op: ProceduralLearningSdkOperation,
    key: ProceduralLearningErrorKeyV1,
) -> Error {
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
    staged_records: Vec<super::store::CompactMutation>,
    staged_events: Vec<MemoryStoreEvent>,
}

impl MemoryRuntime {
    #[inline(never)]
    pub(super) fn verify_and_build_learning_evidence(
        &self,
        delta: &CanonicalTurnDelta,
        input: &bm_core::memory::PostTurnLearningInputV3,
    ) -> Result<Box<PostTurnLearningEvidenceV3>> {
        use ProceduralLearningErrorKeyV1 as K;
        let op = ProceduralLearningSdkOperation::FinalizeTurn;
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
        let conv_id = delta
            .conversation
            .conversation_id
            .as_deref()
            .unwrap_or(delta.conversation.chat_id.as_str())
            .to_owned();
        if delta.subject != self.config.subject_id
            || delta.conversation.channel != self.config.scope.channel
            || delta.conversation.chat_id != self.config.scope.chat_id
            || !self.procedural_subject_active()
        {
            return Err(proc_err(op, K::ScopeMismatch));
        }
        let mut evidence = Box::new(PostTurnLearningEvidenceV3 {
            schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
            memory_space_id: self.config.memory_space_id.clone(),
            mounted_subject_id: self.config.subject_id.clone(),
            conversation_id: conv_id.clone(),
            turn_id: delta.turn_id.clone(),
            canonical_turn_digest: canonical_turn_learning_digest(delta)?,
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
        self.verify_evidence_selection_receipt(&evidence, delta, &conv_id)?;
        if input.tool_call_count as usize != delta.tool_observations.len() {
            return Err(proc_err(op, K::EvidenceConflict));
        }
        Ok(evidence)
    }

    #[inline(never)]
    fn verify_evidence_selection_receipt(
        &self,
        evidence: &PostTurnLearningEvidenceV3,
        delta: &CanonicalTurnDelta,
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
            || receipt.identity.channel != delta.conversation.channel
            || receipt.identity.chat_id != delta.conversation.chat_id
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
        if delta.subject != self.config.subject_id
            || delta.conversation.channel != self.config.scope.channel
            || delta.conversation.chat_id != self.config.scope.chat_id
        {
            return Err(Error::config_code(
                "conversation_transcript_scope",
                "turn_scope_mismatch",
            ));
        }
        let old = self.read_head(&key)?;
        let before_turns = usize::try_from(old.last)
            .map_err(|_| Error::config_code("conversation_transcript", "turn_count_overflow"))?;
        let before_msgs = old.messages.min(MAX_SESSION_ENTRIES as u64) as usize;
        let input = self.input_digest(delta, &host_refs, learning_evidence.as_deref())?;
        if let Some(receipt) = self.check_receipt(&old, &delta.turn_id, &input)? {
            let sess = SessionTurnCommitReport {
                attempted: true,
                committed: false,
                chat_id: delta.conversation.chat_id.clone(),
                before_count: before_msgs,
                after_count: before_msgs,
                committed_messages: Vec::new(),
                skipped_reason: Some("duplicate_turn_id".into()),
            };
            let tx_rep = TranscriptCommitReport {
                key: key.clone(),
                turn_id: delta.turn_id.clone(),
                sequence: receipt.sequence,
                committed: false,
                before_count: before_turns,
                after_count: before_turns,
                skipped_reason: Some("duplicate_turn_id".into()),
            };
            return Ok(Box::new(CommitTurnCoreOutcome {
                key,
                turn_id: delta.turn_id.clone(),
                sequence: receipt.sequence,
                tx_digest: receipt.digest,
                session_commit: sess,
                tx_rep,
                changed: false,
                staged_records: Vec::new(),
                staged_events: Vec::new(),
            }));
        }
        let now = self.config.clock.now_secs().max(1);
        let (prepared_messages, sess) =
            prepare_canonical_turn_session_commit(before_msgs, &key, delta, now);
        if !sess.committed {
            let tx_rep = TranscriptCommitReport {
                key: key.clone(),
                turn_id: delta.turn_id.clone(),
                sequence: old.last,
                committed: false,
                before_count: before_turns,
                after_count: before_turns,
                skipped_reason: sess.skipped_reason.clone(),
            };
            return Ok(Box::new(CommitTurnCoreOutcome {
                key,
                turn_id: delta.turn_id.clone(),
                sequence: old.last,
                tx_digest: String::new(),
                session_commit: sess,
                tx_rep,
                changed: false,
                staged_records: Vec::new(),
                staged_events: Vec::new(),
            }));
        }
        let next_seq = old.next()?;
        let record = self.build_turn_record_boxed(
            &key,
            next_seq,
            delta,
            &prepared_messages,
            &sess.committed_messages,
            host_refs,
            learning_evidence,
            now,
        )?;
        let turn_id = record.turn_id.clone();
        let mut head = old.clone();
        let after_turns = before_turns + 1;
        let (tx_digest, mut staged_records) = self.turn_records(&key, &record, input)?;
        head.append(&record, &tx_digest)?;
        self.save_head(&old, &mut head, &mut staged_records)?;
        let tkey = self.seq_key(&key, next_seq);
        let mut staged_events = vec![self.make_store_event(
            "tx-commit",
            MemoryStoreEventKind::MemoryWrite,
            NS_TX_TURN,
            &tkey,
        )];
        if !defer_commit {
            self.config.store.commit_records(
                &turn_id,
                std::mem::take(&mut staged_records),
                std::mem::take(&mut staged_events),
            )?;
            *self
                .last_conversation_id
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(key.conversation_id.clone());
        }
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
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_turn_record_boxed(
        &self,
        key: &ConversationKey,
        next_seq: u64,
        delta: &CanonicalTurnDelta,
        prepared_messages: &[bm_core::memory::TranscriptInputMessage],
        committed_messages: &[bm_core::memory::CommittedSessionMessage],
        host_refs: Vec<HostOpaqueRef>,
        learning_evidence: Option<Box<PostTurnLearningEvidenceV3>>,
        now: u64,
    ) -> Result<Box<TranscriptTurnRecord>> {
        let mut record = super::compact_turn_doc::build_turn_record_from_delta_boxed(
            key,
            next_seq,
            delta,
            prepared_messages,
            committed_messages,
            host_refs,
            learning_evidence,
            now,
        )?;
        record.source_scope = Some(Box::new(self.config.fact_partition.scope().clone()));
        record.learning_ceiling = self.subject_registry().learning_controls(self.subject_id());
        record.mounted_relationship_id = record
            .require_source_scope()?
            .relationship()
            .map(|scope| scope.relationship_id.clone());
        Ok(record)
    }

    #[inline(never)]
    pub fn commit_transcript(
        &self,
        mut request: MemoryTranscriptCommitRequest,
    ) -> Result<MemoryTranscriptCommitReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("commit_transcript", self.capabilities.write)?;
        if let Some(names) = &self.config.names {
            names.bind_turn(&self.config.scoped_runtime, &mut request.turn);
        }
        let _guard = self.config.store.transcript_guard()?;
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
        let mut request = request;
        if let Some(names) = &self.config.names {
            names.bind_turn(&self.config.scoped_runtime, &mut request.turn);
        }
        self.finalize_turn_ref(&request)
    }

    #[inline(never)]
    fn finalize_turn_ref(
        &self,
        request: &MemoryTurnFinalizeRequest,
    ) -> Result<MemoryTurnFinalizeReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("finalize_turn", self.capabilities.write)?;
        let guard = self.config.store.transcript_guard()?;
        let evidence = self.verify_and_build_learning_evidence(&request.turn, &request.learning)?;
        let mut committed =
            self.commit_turn_core(&request.turn, Vec::new(), Some(evidence), true)?;
        if !committed.changed {
            let result = MemoryConsolidationReport {
                state: MemoryConsolidationState::NotScheduled,
                job_id: None,
                reason: "already_finalized".into(),
            };
            return Ok(self.assemble_finalize_report(committed, result, request.mode_input));
        }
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
        drop(guard);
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
            if committed.changed {
                RuntimeLifecycleEffect::RecordOperatorAction
            } else {
                RuntimeLifecycleEffect::Noop
            },
            committed.changed,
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
        mut follow_records: Vec<super::store::CompactMutation>,
        staged_events: Vec<MemoryStoreEvent>,
    ) -> Result<MemoryConsolidationReport> {
        let now = self.config.clock.now_secs().max(1);
        if let Some(inward_rec) = self.build_l0_inward_redo_record(request, now)? {
            follow_records.push(inward_rec);
        }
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
    ) -> Result<Option<super::store::CompactMutation>> {
        if request.turn.source.ingress != crate::IngressKind::User
            || request.turn.source.channel == "cron"
            || request.turn.conversation.channel == "cron"
        {
            return Ok(None);
        }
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
        let partition = &self.config.fact_partition;
        let mut row = self.load_inward_for(partition)?;
        let inward = &mut row.state;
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
        CompactEspStore::put_json_serialized(
            NS_SOUL_INWARD,
            &super::soul_lineage::inward_key(partition),
            &*row,
        )
        .map(Some)
    }

    pub(super) fn esp_privacy_policy_digest(&self) -> String {
        let priv_bytes = format!(
            "{}:{}:{}",
            self.config.privacy_policy.prompt_projection_allowed,
            self.config.privacy_policy.private_plane_projection_allowed,
            self.config
                .privacy_policy
                .governance_model_disclosure_allowed
        );
        format!("sha256:{:x}", Sha256::digest(priv_bytes.as_bytes()))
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
        let priv_auth = PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: POST_TURN_GOVERNANCE_PRIVACY_AUTHORITY_SCHEMA_VERSION,
            exact_policy_digest: self.esp_privacy_policy_digest(),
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
    ) -> Result<(super::store::CompactMutation, String)> {
        let identity = PostTurnGovernanceIdentityV2::new(
            &self.config.memory_space_id,
            &self.config.subject_id,
            &key.channel_id,
            &request.turn.conversation.chat_id,
            &key.conversation_id,
            turn_id,
        )?;
        let job = self.create_pending_gov_job_boxed(
            identity,
            sequence,
            tx_digest,
            request.turn.candidate_ids.clone(),
            request.learning.tool_call_count,
            now,
        )?;
        let jid = job.job_id.clone();
        let rec = CompactEspStore::put_json_serialized(
            NS_GOV_JOB,
            &self.governance_job_key(&jid),
            &*job,
        )?;
        Ok((rec, jid))
    }

    #[inline(never)]
    pub(super) fn create_pending_gov_job_boxed(
        &self,
        identity: PostTurnGovernanceIdentityV2,
        sequence: u64,
        tx_digest: String,
        candidate_ids: Vec<String>,
        tool_call_count: u32,
        now: u64,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let (exec_binding, rb_digest, priv_auth) = self.build_gov_job_authority_digests();
        Ok(Box::new(PostTurnGovernanceJob::pending(
            identity,
            sequence,
            tx_digest,
            rb_digest,
            exec_binding,
            priv_auth,
            candidate_ids,
            tool_call_count,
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
        let (slice, next_cursor) = self.turn_page(
            "replay_transcript",
            &key,
            request.view,
            request.limit,
            request.cursor,
        )?;
        let has_more = next_cursor.is_some();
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
            next_cursor,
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
        let page = self.catalog_page(&request)?;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recall,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::Noop,
            false,
            "conversations_listed",
        );
        Ok(MemoryConversationListReport {
            page,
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
        let page = self.timeline_page(
            &key,
            request.view,
            request.anchor,
            request.limit,
            request.cursor,
        )?;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recall,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::Noop,
            false,
            "timeline_queried",
        );
        Ok(MemoryTranscriptTimelineReport {
            page,
            lifecycle_report,
        })
    }

    pub fn search_transcripts(
        &self,
        _request: MemoryTranscriptSearchRequest,
    ) -> Result<MemoryTranscriptSearchReport> {
        self.ensure_visible("search_transcripts", self.capabilities.transcript_search)?;
        Err(Error::capability_unavailable(
            "transcript_search",
            "search_transcripts",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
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
        Err(Error::capability_unavailable(
            "transcript_activity",
            "query_transcript_activity",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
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
        let _guard = self.config.store.transcript_guard()?;
        let old = self.read_head(&key)?;
        if request
            .idempotency_key
            .as_deref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(Error::config_code(
                "write.transcript_attrs",
                "empty_idempotency_key",
            ));
        }
        let budget = self.shared_runtime_budget();
        if request.attrs.len() > budget.store_working_set.max_transaction_addresses {
            return Err(Error::config_code(
                "store_medium_capacity",
                "attribute_batch_exceeds_working_set",
            ));
        }
        let quotas = budget.transcript_governance_budget;
        let mut rows =
            std::collections::BTreeMap::<u64, Vec<bm_core::memory::TranscriptAttrEnvelope>>::new();
        let mut rejected = Vec::new();
        let mut accepted = Vec::new();
        for attr in request.attrs {
            let turn = self.governed_turn(&old, &attr.target.turn_id)?;
            let validation = turn
                .as_ref()
                .ok_or_else(|| Error::config_code("transcript_attr", "turn_not_found"))
                .and_then(|turn| attr.validate_for_record(turn));
            let mut reason = validation.err().map(|e| e.to_string());
            if let Some(turn) = turn.as_ref().filter(|_| reason.is_none()) {
                let existing = match rows.entry(turn.sequence) {
                    std::collections::btree_map::Entry::Vacant(entry) => entry.insert(
                        self.config
                            .store
                            .get_json(NS_TX_ATTR, &self.seq_key(&key, turn.sequence))?
                            .unwrap_or_default(),
                    ),
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                };
                let same = |a: &bm_core::memory::TranscriptAttrEnvelope| {
                    a.target == attr.target && a.key == attr.key
                };
                if accepted.iter().any(same) {
                    reason = Some("duplicate_attr_target_and_key".to_owned());
                } else if let Some(index) = existing.iter().position(same) {
                    existing[index] = attr.clone();
                } else if existing.len() >= quotas.max_attrs_per_turn
                    || (attr.target.message_id.is_some()
                        && existing.iter().filter(|a| a.target == attr.target).count()
                            >= quotas.max_attrs_per_message)
                {
                    reason = Some("transcript_attr_profile_limit".into());
                } else {
                    existing.push(attr.clone());
                }
            }
            if let Some(reason) = reason {
                rejected.push(bm_core::memory::TranscriptAttrWriteRejection {
                    attr_id: attr.attr_id,
                    attr_key: attr.key,
                    reason,
                });
            } else {
                accepted.push(attr);
            }
        }
        let changed = !request.dry_run && !accepted.is_empty();
        if changed {
            let mut records = Vec::new();
            let mut digest = Sha256::new();
            for (seq, attrs) in rows {
                let key = self.seq_key(&key, seq);
                let rec = CompactEspStore::put_json_serialized(NS_TX_ATTR, &key, &attrs)?;
                if let super::store::CompactMutation::PutJson { raw_json, .. } = &rec {
                    digest.update(key.as_bytes());
                    digest.update(Sha256::digest(raw_json));
                }
                records.push(rec);
            }
            let mut head = old.clone();
            self.attrs_changed(&mut head, &digest.finalize())?;
            self.save_head(&old, &mut head, &mut records)?;
            self.config
                .store
                .commit_records("transcript-attributes", records, Vec::new())?;
        }
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::RecordOperatorAction,
            changed,
            "transcript_attrs_recorded",
        );
        Ok(MemoryTranscriptAttrWriteReport {
            key,
            accepted_attrs: accepted,
            rejected_attrs: rejected,
            redactions_preview: Vec::new(),
            profile_budget_applied: false,
            audit_event_id: None,
            dry_run: request.dry_run,
            lifecycle_report,
        })
    }

    pub fn export_transcript(
        &self,
        request: MemoryTranscriptExportRequest,
    ) -> Result<MemoryTranscriptExportReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("export_transcript", self.capabilities.transcript_export)?;
        let key = ConversationKey::new(
            request.memory_space_id,
            request.channel_id,
            request.conversation_id,
        )?;
        let (slice, next_cursor) = self.turn_page(
            "export_transcript",
            &key,
            bm_core::memory::TranscriptReplayView::Export,
            request.limit,
            request.cursor,
        )?;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recall,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::Noop,
            false,
            "transcript_exported",
        );
        Ok(MemoryTranscriptExportReport {
            slice,
            has_more: next_cursor.is_some(),
            next_cursor,
            lifecycle_report,
        })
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
        let _guard = self.config.store.transcript_guard()?;
        let now = self.config.clock.now_secs().max(1);
        let (affected, affected_turn_ids, pending) = self.change_transcript_state(
            &key,
            request.turn_id.as_deref(),
            request.transition,
            now,
        )?;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::RecordOperatorAction,
            affected > 0,
            "transcript_lifecycle_updated",
        );
        Ok(MemoryTranscriptLifecycleReport {
            transcript: TranscriptLifecycleReport {
                key,
                transition: request.transition,
                affected_turns: affected,
                deferred_raw_reclamation_turns: Some(pending),
                affected_turn_ids: affected_turn_ids.clone(),
                affected_message_ids: Vec::new(),
                affected_host_refs: Vec::new(),
                redacted_host_refs: 0,
                host_ref_redactions: Vec::new(),
                derived_memory_refs: Vec::new(),
                profile_budget_applied: affected > affected_turn_ids.len(),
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
        let _guard = self.config.store.transcript_guard()?;
        let head = self.read_head(&key)?;
        let mut rebuilt = (head.needs_preview_index()
            && self.config.store.open_report().mount_mode == crate::StoreMountMode::ReadWrite)
            .then(|| head.start_preview_rebuild());
        for seq in 1..=head.last {
            let turn = self.read_sequence(&head, seq)?;
            let receipt = self
                .receipt(&key, &turn.turn_id)?
                .ok_or_else(|| Error::config_code("compact_esp_transcript", "receipt_missing"))?;
            if receipt.sequence != seq {
                return Err(Error::config_code(
                    "compact_esp_transcript",
                    "receipt_sequence_mismatch",
                ));
            }
            if let Some(candidate) = &mut rebuilt {
                candidate.observe(&turn);
            }
        }
        let repaired = rebuilt.is_some();
        if let Some(mut rebuilt) = rebuilt {
            head.verify_rebuilt_views(&rebuilt)?;
            let mut records = Vec::new();
            self.save_head(&head, &mut rebuilt, &mut records)?;
            self.config
                .store
                .commit_records("transcript-preview-repair", records, Vec::new())?;
        }
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recover,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            if repaired {
                RuntimeLifecycleEffect::RunMaintenance
            } else {
                RuntimeLifecycleEffect::Noop
            },
            repaired,
            "transcript_checked",
        );
        Ok(MemoryTranscriptRepairReport {
            transcript: TranscriptRepairReport {
                key,
                checked_turns: head.last as usize,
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

    pub fn read_procedural_producer(
        &self,
        _binding_id: &str,
    ) -> Result<Option<crate::MemoryProceduralProducerReadReport>> {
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

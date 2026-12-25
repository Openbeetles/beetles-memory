//! Unified v32 turn-settlement primitives for `target-esp` (Batch U4).
//!
//! Splits `finish_turn` into three sequential `#[inline(never)]` phases
//! (item collection/orphan synthesis -> turn sealing/OBS write -> head/meta/learning)
//! so every single Xtensa ENTRY frame stays `<= 2048 B` and the static call chain
//! stays `<= 6144 B`.

use bm_core::memory::{
    admit_turn_items_batch, assess_soul_pulse_signals,
    build_interrupted_orphan_tool_results_with_items, compute_canonical_turn_digest_v3,
    BeginTurnIntent, CanonicalTurnDelta, ConversationMeta, ConversationScope, FinishTurnIntent,
    MemoryMutationReceipt, MemoryTurnDeliveryStatus, PostTurnGovernanceIdentityV2,
    PostTurnLearningEvidenceV3, PostTurnLearningInputV3, ProceduralFeedbackAuthorityV2,
    SelfRuntimeJobPayload, SelfRuntimeTrigger, StaleOpenTurnPolicy, TranscriptAssistantMessage,
    TranscriptInputMessage, TranscriptItemInput, TranscriptItemRecord, TranscriptLifecycleState,
    TranscriptRedactionState, TranscriptTurnHeader, TranscriptTurnRecord, TurnExecutionObservation,
    TurnPhase, TurnTerminalStatus, POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::ops::V32FinishTurnReport;
use crate::store_internal::event::MemoryStoreEventKind;
use crate::store_internal::mutation::StoreMutationBatchReport;
use crate::{ProceduralLearningErrorKeyV1, ProceduralLearningSdkOperation};

use super::compact_turn_doc::{
    into_turn_record_with_evidence_boxed, put_stored_turn_boxed, CompactStoredTurnV1,
    CompactTurnV32ExtV1,
};
use super::compact_turn_items::{
    append_compact_item_to_session_parts, compact_from_transcript_item, item_chunk_key,
    mark_compact_item_superseded, pack_turn_item_chunks, NS_TX_ITEM, NS_TX_META, NS_TX_OBS,
};
use super::governance_maint::NS_GOV_JOB;
use super::soul_ops::NS_SOUL_INWARD;
use super::store::{CompactEspStore, CompactMutation};
use super::transcript_head::Head;
use super::turn_transcript_ops::{proc_err, NS_TX_TURN};
use super::unified_turn_durable::EspDurableOp;
use super::MemoryRuntime;

const STAGE: &str = "esp_unified_transcript";

fn delivery_for_terminal(status: TurnTerminalStatus) -> MemoryTurnDeliveryStatus {
    match status {
        TurnTerminalStatus::Completed => MemoryTurnDeliveryStatus::Delivered,
        TurnTerminalStatus::UserOnly => MemoryTurnDeliveryStatus::UserOnly,
        TurnTerminalStatus::Cancelled => MemoryTurnDeliveryStatus::Cancelled,
        TurnTerminalStatus::UpstreamFailed => MemoryTurnDeliveryStatus::UpstreamFailed,
        TurnTerminalStatus::IncompleteStream | TurnTerminalStatus::InterruptedByCrash => {
            MemoryTurnDeliveryStatus::IncompleteStream
        }
        TurnTerminalStatus::RejectedByPolicy => MemoryTurnDeliveryStatus::RejectedByPolicy,
    }
}

impl MemoryRuntime {
    #[inline(never)]
    fn enqueue_esp_learning_job_if_permitted(
        &self,
        intent: &FinishTurnIntent,
        seq: u64,
        stored_digest: String,
        tool_count: u32,
        now: u64,
        records: &mut Vec<CompactMutation>,
    ) -> Result<bool> {
        let identity = PostTurnGovernanceIdentityV2::new(
            &self.config.memory_space_id,
            &self.config.subject_id,
            &intent.key.channel_id,
            &self.config.scope.chat_id,
            &intent.key.conversation_id,
            &intent.turn_id,
        )?;
        let job = self.create_pending_gov_job_boxed(
            identity,
            seq,
            stored_digest,
            Vec::new(),
            tool_count,
            now,
        )?;
        records.push(CompactEspStore::put_json_serialized(
            NS_GOV_JOB,
            &self.governance_job_key(&job.job_id),
            &*job,
        )?);
        Ok(true)
    }

    #[inline(never)]
    fn pack_finish_turn_report_boxed(
        meta: Box<ConversationMeta>,
        header: Box<TranscriptTurnHeader>,
        synthetic_orphan_items: Vec<TranscriptItemRecord>,
        permits_post_turn_learning: bool,
        mutation_report: Box<StoreMutationBatchReport>,
    ) -> Box<V32FinishTurnReport> {
        Box::new(V32FinishTurnReport {
            meta: *meta,
            header: *header,
            synthetic_orphan_items,
            permits_post_turn_learning,
            mutation_report: *mutation_report,
        })
    }

    #[inline(never)]
    fn finish_turn_replay_boxed(
        &self,
        intent: &FinishTurnIntent,
        old: &Head,
        skey: &str,
        stored: Box<CompactStoredTurnV1>,
        now: u64,
    ) -> Result<Box<V32FinishTurnReport>> {
        let mut header = Self::header_from_stored_boxed(&stored)?;
        let has_obs = stored
            .head
            .v32_ext
            .as_deref()
            .is_some_and(|e| e.has_execution_observation);
        drop(stored);
        header.execution_observation = self.load_turn_observation_boxed(skey, has_obs)?;
        let permits = header.permits_post_turn_learning();
        let meta = self.load_or_init_meta_boxed(&intent.key, old, now)?;
        let rep = Box::new(self.make_esp_mutation_report(
            format!("v32-finish-replay-{}", intent.turn_id),
            0,
            0,
            false,
            Vec::new(),
        ));
        Ok(Self::pack_finish_turn_report_boxed(
            meta,
            header,
            Vec::new(),
            permits,
            rep,
        ))
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn finish_turn_collect_items_esp(
        &self,
        intent: &FinishTurnIntent,
        head: &mut Head,
        seq: u64,
        stored: &mut CompactStoredTurnV1,
        header: &mut TranscriptTurnHeader,
        now: u64,
        records: &mut Vec<CompactMutation>,
    ) -> Result<(Vec<TranscriptItemRecord>, Vec<TranscriptItemRecord>)> {
        let mut all_items = self.load_all_turn_items_esp(&intent.key, stored)?;
        let mut synth = Vec::new();
        if !header.open_tool_call_ids.is_empty() {
            if intent.terminal_status == TurnTerminalStatus::Completed {
                return Err(Error::conflict(STAGE, "open_tool_calls_remaining"));
            }
            let hkey = self.head_key(&intent.key);
            let actor = header.actor.clone();
            synth = build_interrupted_orphan_tool_results_with_items(
                header,
                &all_items,
                head.next_item_seq.saturating_add(1),
                now,
                &actor,
            )?;
            if !synth.is_empty() {
                head.next_item_seq = synth.last().expect("nonempty").item_seq;
                let tail = self.load_tail_chunk_boxed(&hkey, seq, stored.head.item_chunk_count)?;
                let compact: Vec<_> = synth.iter().map(compact_from_transcript_item).collect();
                let (new_chunks, chunk_muts) =
                    pack_turn_item_chunks(&hkey, seq, stored.head.item_chunk_count, tail, compact)?;
                stored.head.item_chunk_count = new_chunks;
                records.extend(chunk_muts);
            }
        }
        all_items.extend(synth.iter().cloned());
        Ok((all_items, synth))
    }

    #[inline(never)]
    fn validate_esp_v32_learning_and_receipt(
        &self,
        intent: &FinishTurnIntent,
        header: &mut TranscriptTurnHeader,
    ) -> Result<()> {
        use ProceduralLearningErrorKeyV1 as K;
        let op = ProceduralLearningSdkOperation::FinalizeTurn;
        if let Some(input) = intent.learning_input.as_deref() {
            if input.has_authorized_content() || !input.agent_tool_feedback.is_empty() {
                return Err(proc_err(op, K::CapabilityUnavailable));
            }
            if intent.terminal_status != TurnTerminalStatus::Completed {
                return Err(Error::config_code(
                    STAGE,
                    "learning_input_requires_completed_turn",
                ));
            }
            if input.has_signed_turn_context()
                && !self
                    .capabilities
                    .procedural_learning
                    .selection_receipt
                    .visible
            {
                return Err(proc_err(op, K::CapabilityUnavailable));
            }
            if !input.validate_production_contract() {
                return Err(proc_err(op, K::EvidenceConflict));
            }
            if input.human_confirmation_operation_id.is_some() {
                return Err(proc_err(op, K::ConfirmationAuthorityInvalid));
            }
            if let Some(receipt) = input.selection_receipt.as_ref() {
                if let Some(explicit) = intent.selection_receipt_id.as_deref() {
                    if explicit != receipt.selection_digest {
                        return Err(Error::config_code(STAGE, "selection_receipt_id_mismatch"));
                    }
                }
                header.selection_receipt_id = Some(receipt.selection_digest.clone());
            } else if let Some(explicit) = intent.selection_receipt_id.as_deref() {
                header.selection_receipt_id = Some(explicit.to_owned());
            }
        } else if let Some(explicit) = intent.selection_receipt_id.as_deref() {
            header.selection_receipt_id = Some(explicit.to_owned());
        }
        Ok(())
    }

    #[inline(never)]
    fn build_esp_v32_learning_evidence_boxed(
        &self,
        intent: &FinishTurnIntent,
        header: &TranscriptTurnHeader,
        settled_at: u64,
        digest: &str,
        tool_count: usize,
    ) -> Result<Option<Box<PostTurnLearningEvidenceV3>>> {
        use ProceduralLearningErrorKeyV1 as K;
        let op = ProceduralLearningSdkOperation::FinalizeTurn;
        let Some(input) = intent.learning_input.as_deref() else {
            return Ok(None);
        };
        if header.key.memory_space_id != self.config.memory_space_id
            || header.mounted_subject_id != self.config.subject_id
            || header.key.channel_id != self.config.scope.channel
            || header.session_chat_id() != self.config.scope.chat_id
            || !self.procedural_subject_active()
        {
            return Err(proc_err(op, K::ScopeMismatch));
        }
        if let Some(receipt) = input.selection_receipt.as_ref() {
            self.config
                .store
                .verify_procedural_selection_receipt(receipt)
                .map_err(|_| proc_err(op, K::ReceiptInvalid))?;
            if receipt.identity.memory_space_id != header.key.memory_space_id
                || receipt.identity.mounted_subject_id != header.mounted_subject_id
                || receipt.identity.channel != header.key.channel_id
                || receipt.identity.chat_id != header.session_chat_id()
                || receipt.identity.conversation_id != header.key.conversation_id
                || receipt.identity.turn_id != header.turn_id
                || receipt.applicability
                    != self
                        .procedural_applicability_for_conversation(&header.key.conversation_id)?
            {
                return Err(proc_err(op, K::ScopeMismatch));
            }
            let clock_now = self.config.clock.now_secs();
            if receipt.issued_at > clock_now
                || clock_now >= receipt.expires_at
                || receipt.issued_at > settled_at
                || settled_at >= receipt.expires_at
                || receipt.expires_at.saturating_sub(receipt.issued_at) != 86_400
            {
                return Err(proc_err(op, K::ReceiptInvalid));
            }
        }
        if input.tool_call_count as usize != tool_count {
            return Err(proc_err(op, K::EvidenceConflict));
        }
        let mut evidence = Box::new(PostTurnLearningEvidenceV3 {
            schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
            memory_space_id: header.key.memory_space_id.clone(),
            mounted_subject_id: header.mounted_subject_id.clone(),
            conversation_id: header.key.conversation_id.clone(),
            turn_id: header.turn_id.clone(),
            canonical_turn_digest: digest.to_owned(),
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
        Ok(Some(evidence))
    }

    #[inline(never)]
    fn stage_esp_superseded_previous_turn(
        &self,
        intent: &FinishTurnIntent,
        header: &TranscriptTurnHeader,
        head: &mut Head,
        now: u64,
        records: &mut Vec<CompactMutation>,
    ) -> Result<()> {
        let Some(old_turn_id) = header.supersedes_turn_id.as_deref() else {
            return Ok(());
        };
        if old_turn_id == header.turn_id {
            return Err(Error::config_code(STAGE, "turn_cannot_supersede_itself"));
        }
        let old_receipt = self
            .receipt(&intent.key, old_turn_id)?
            .ok_or_else(|| Error::config_code(STAGE, "superseded_turn_not_found"))?;
        let old_seq = old_receipt.sequence;
        if old_seq < head.visible_start() {
            return Err(Error::conflict(STAGE, "superseded_turn_unavailable"));
        }
        let old_skey = self.seq_key(&intent.key, old_seq);
        let mut old_stored = self
            .load_stored_turn_raw_boxed(&old_skey, usize::MAX)?
            .ok_or_else(|| Error::config_code(STAGE, "superseded_turn_not_found"))?;
        if old_stored.head.turn_phase().is_open() {
            return Err(Error::conflict(STAGE, "cannot_supersede_open_turn"));
        }
        let before = (
            old_stored.head.lifecycle_state,
            old_stored.head.redaction_state,
        );
        if before.0 != TranscriptLifecycleState::RawDeleted
            && before.0 != TranscriptLifecycleState::Superseded
        {
            old_stored.head.lifecycle_state = TranscriptLifecycleState::Superseded;
            old_stored.head.updated_at = old_stored.head.updated_at.max(now);
            let after = (
                old_stored.head.lifecycle_state,
                old_stored.head.redaction_state,
            );
            head.apply_state_transition(before, after)?;
            records.push(put_stored_turn_boxed(&old_skey, &old_stored)?);
            let hkey = self.head_key(&intent.key);
            for idx in 0..old_stored.head.item_chunk_count {
                let mut chunk = self.load_turn_chunk_boxed(&hkey, old_seq, idx, usize::MAX)?;
                for item in &mut chunk.items {
                    mark_compact_item_superseded(item);
                }
                let ckey = item_chunk_key(&hkey, old_seq, idx);
                records.push(CompactEspStore::put_json_serialized(
                    NS_TX_ITEM, &ckey, &*chunk,
                )?);
            }
            records.push(CompactEspStore::put_json_serialized(
                super::transcript_head::NS_APPLIED,
                &old_skey,
                &serde_json::json!({
                    "generation": head.generation,
                    "active": false,
                    "raw_available": after.1 == TranscriptRedactionState::RawAvailable,
                }),
            )?);
        }
        Ok(())
    }

    #[inline(never)]
    fn stage_esp_v32_soul_l0_and_swc(
        &self,
        header: &TranscriptTurnHeader,
        rec: &TranscriptTurnRecord,
        now: u64,
        records: &mut Vec<CompactMutation>,
    ) -> Result<()> {
        if !matches!(
            header.turn_phase,
            TurnPhase::Settled(TurnTerminalStatus::Completed | TurnTerminalStatus::UserOnly)
        ) {
            return Ok(());
        }
        if header.turn_phase == TurnPhase::Settled(TurnTerminalStatus::Completed)
            && header.source.ingress == crate::IngressKind::User
            && header.source.channel != "cron"
            && header.key.channel_id != "cron"
        {
            self.stage_esp_v32_soul_l0(header, rec, now, records)?;
        }
        self.stage_esp_v32_swc(rec, now, records)
    }

    #[inline(never)]
    fn stage_esp_v32_soul_l0(
        &self,
        header: &TranscriptTurnHeader,
        rec: &TranscriptTurnRecord,
        now: u64,
        records: &mut Vec<CompactMutation>,
    ) -> Result<()> {
        let partition = &self.config.fact_partition;
        let mut row = self.load_inward_for(partition)?;
        let user_text: String = rec
            .input_messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let reply_text: String = rec
            .assistant_messages
            .iter()
            .map(|a| a.message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let tool_calls = header
            .learning_evidence
            .as_deref()
            .map_or(0, |e| e.tool_call_count);
        let payload = SelfRuntimeJobPayload {
            trigger: SelfRuntimeTrigger::PostReply,
            user_content: user_text,
            reply_content: reply_text,
            source_channel: header.key.channel_id.clone(),
            tool_calls,
            external_content_used: header.external_content_used,
            now_secs: now,
            user_local_time: None,
        };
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
            sc.last_user_chat_id = rec.session_chat_id.clone();
            sc.last_user_channel = payload.source_channel;
            sc.updated_at = now;
            inward.self_continuity = Some(sc);
        }
        records.push(CompactEspStore::put_json_serialized(
            NS_SOUL_INWARD,
            &super::soul_lineage::inward_key(partition),
            &*row,
        )?);
        Ok(())
    }

    #[inline(never)]
    fn stage_esp_v32_swc(
        &self,
        rec: &TranscriptTurnRecord,
        now: u64,
        records: &mut Vec<CompactMutation>,
    ) -> Result<()> {
        let delta = CanonicalTurnDelta {
            turn_id: rec.turn_id.clone(),
            conversation: ConversationScope {
                channel: rec.key.channel_id.clone(),
                chat_id: rec.session_chat_id.clone(),
                conversation_id: Some(rec.key.conversation_id.clone()),
            },
            subject: rec.subject.clone(),
            delivery_status: rec.delivery_status,
            source: rec.source.clone(),
            actor: Some(rec.actor.clone()),
            input_messages: rec
                .input_messages
                .iter()
                .map(|m| TranscriptInputMessage {
                    role: m.role.clone(),
                    content: m.content.clone(),
                    authority: m.authority,
                    observed_at: m.observed_at,
                    speaker_kind: m.actor.speaker_kind.clone(),
                    speaker_id: m.actor.speaker_id.clone(),
                })
                .collect(),
            assistant_messages: rec
                .assistant_messages
                .iter()
                .map(|a| TranscriptAssistantMessage {
                    message: TranscriptInputMessage {
                        role: a.message.role.clone(),
                        content: a.message.content.clone(),
                        authority: a.message.authority,
                        observed_at: a.message.observed_at,
                        speaker_kind: a.message.actor.speaker_kind.clone(),
                        speaker_id: a.message.actor.speaker_id.clone(),
                    },
                    settlement: a.settlement,
                })
                .collect(),
            tool_observations: rec.tool_observations.clone(),
            external_content_used: rec.external_content_used,
            candidate_ids: Vec::new(),
        };
        if let Some(pulse) = self.distill_esp_pulse_for_turn(&rec.key, &delta, rec.sequence, now) {
            if let Some(swc_rec) = self.build_swc_redo_for_pulses(vec![pulse])? {
                records.push(swc_rec);
            }
        }
        Ok(())
    }

    #[inline(never)]
    fn populate_and_validate_esp_settled_header(
        header: &mut TranscriptTurnHeader,
        all_items: &[TranscriptItemRecord],
        session_chat_id: &str,
    ) -> Result<String> {
        let digest = compute_canonical_turn_digest_v3(header, all_items)?;
        header.canonical_turn_digest = Some(digest.clone());
        let summary = bm_core::memory::build_settled_summary_from_items(
            header,
            all_items,
            Some(session_chat_id),
            Vec::new(),
        )?;
        header.settled_summary = Some(summary);
        header.validate_header()?;
        Ok(digest)
    }

    #[inline(never)]
    #[allow(clippy::type_complexity)]
    fn prepare_finish_turn_seal_boxed(
        &self,
        intent: &FinishTurnIntent,
        session_chat_id: &str,
        header: &mut TranscriptTurnHeader,
        all_items: &[TranscriptItemRecord],
        now: u64,
    ) -> Result<(
        u64,
        String,
        Option<Box<bm_core::memory::PostTurnLearningEvidenceV3>>,
    )> {
        let settled_at = now.max(header.created_at);
        header.turn_phase = TurnPhase::Settled(intent.terminal_status);
        header.open_seen_tool_call_ids.clear();
        header.open_tool_result_digests.clear();
        header.settled_at = Some(settled_at);
        header.updated_at = header.updated_at.max(settled_at);
        header.execution_observation =
            Self::clone_opt_execution_observation_boxed(intent.execution_observation.as_deref());
        header.learning_evidence = None;
        let digest =
            Self::populate_and_validate_esp_settled_header(header, all_items, session_chat_id)?;
        let tool_count = header
            .settled_summary
            .as_ref()
            .map_or(0, |s| s.tool_observations.len());
        let evidence = self.build_esp_v32_learning_evidence_boxed(
            intent, header, settled_at, &digest, tool_count,
        )?;
        header.learning_evidence = Self::clone_opt_learning_evidence_boxed(evidence.as_deref());
        if header.learning_evidence.is_some() {
            Self::validate_turn_header_out_of_line(header)?;
        }
        Ok((settled_at, digest, evidence))
    }

    #[inline(never)]
    fn clone_opt_execution_observation_boxed(
        obs: Option<&TurnExecutionObservation>,
    ) -> Option<Box<TurnExecutionObservation>> {
        obs.map(|value| Box::new(value.clone()))
    }

    #[inline(never)]
    fn clone_opt_learning_evidence_boxed(
        ev: Option<&PostTurnLearningEvidenceV3>,
    ) -> Option<Box<PostTurnLearningEvidenceV3>> {
        ev.map(|value| Box::new(value.clone()))
    }

    #[inline(never)]
    fn validate_turn_header_out_of_line(header: &TranscriptTurnHeader) -> Result<()> {
        header.validate_header()
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn finish_turn_seal_stored_esp(
        &self,
        intent: &FinishTurnIntent,
        skey: &str,
        mut stored: Box<CompactStoredTurnV1>,
        header: &TranscriptTurnHeader,
        all_items: &[TranscriptItemRecord],
        settled_at: u64,
        digest: String,
        evidence: Option<Box<bm_core::memory::PostTurnLearningEvidenceV3>>,
        records: &mut Vec<CompactMutation>,
    ) -> Result<(Box<TranscriptTurnRecord>, String, bool)> {
        let permits = header.permits_post_turn_learning();
        stored.head.set_turn_phase(header.turn_phase);
        stored.head.delivery_status = delivery_for_terminal(intent.terminal_status);
        stored.head.canonical_turn_digest = digest;
        stored.head.first_item_seq = header.first_item_seq;
        stored.head.last_item_seq = header.last_item_seq;
        stored.head.item_count = header.item_count as u32;
        stored.head.updated_at = header.updated_at;
        stored.learning_evidence_json =
            super::compact_turn_doc::encode_learning_evidence(evidence.as_deref())?;
        let ext = stored
            .head
            .v32_ext
            .get_or_insert_with(|| Box::new(CompactTurnV32ExtV1::default()));
        ext.open_tool_call_ids.clear();
        ext.open_seen_tool_call_ids.clear();
        self.stage_append_cleanup(
            &intent.key,
            header.turn_seq,
            std::mem::take(&mut ext.append_pages),
            records,
        )?;
        ext.tool_result_digests.clear();
        ext.has_execution_observation = intent.execution_observation.is_some();
        ext.settled_at = Some(settled_at);
        ext.selection_receipt_id = header.selection_receipt_id.clone();
        if let Some(obs) = intent.execution_observation.as_deref() {
            records.push(CompactEspStore::put_json_serialized(NS_TX_OBS, skey, obs)?);
        }
        let turn_put = put_stored_turn_boxed(skey, &stored)?;
        let stored_digest = match &turn_put {
            CompactMutation::PutJson { raw_json, .. } => Self::sha256_prefixed_raw(raw_json),
            _ => unreachable!(),
        };
        records.push(turn_put);
        let mut rec = into_turn_record_with_evidence_boxed(stored, evidence)?;
        for item in all_items {
            let c = compact_from_transcript_item(item);
            append_compact_item_to_session_parts(
                &c,
                &rec.turn_id,
                &rec.actor,
                &mut rec.input_messages,
                &mut rec.assistant_messages,
            );
        }
        Ok((rec, stored_digest, permits))
    }

    #[inline(never)]
    fn sha256_prefixed_raw(raw: &[u8]) -> String {
        format!("sha256:{:x}", Sha256::digest(raw))
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn finish_turn_finalize_head_and_meta_esp(
        &self,
        intent: &FinishTurnIntent,
        old: &Head,
        head: &mut Head,
        seq: u64,
        rec: &TranscriptTurnRecord,
        stored_digest: String,
        permits: bool,
        now: u64,
        records: &mut Vec<CompactMutation>,
    ) -> Result<(Box<ConversationMeta>, bool)> {
        head.active_turn_id = None;
        head.active_turn_seq = 0;
        head.record_settled_turn(rec, &stored_digest)?;
        records.push(self.put_v32_turn_receipt_record(
            &intent.key,
            &intent.turn_id,
            seq,
            stored_digest.clone(),
        )?);
        let enqueued = if permits {
            let tool_count = u32::try_from(rec.tool_observations.len()).unwrap_or(u32::MAX);
            self.enqueue_esp_learning_job_if_permitted(
                intent,
                seq,
                stored_digest,
                tool_count,
                now,
                records,
            )?
        } else {
            false
        };
        let hkey = self.head_key(&intent.key);
        let mut meta = self.load_or_init_meta_boxed(&intent.key, head, now)?;
        meta.active_turn_id = None;
        if intent.execution_observation.is_some() {
            meta.last_execution_observation_turn_id = Some(intent.turn_id.clone());
        }
        meta.last_turn_seq = head.last;
        meta.last_settled_turn_seq = head.effective_settled_last();
        meta.last_item_seq = head.next_item_seq;
        meta.revision = meta.revision.saturating_add(1);
        meta.updated_at = meta.updated_at.max(now);
        records.push(CompactEspStore::put_json_serialized(
            NS_TX_META, &hkey, &*meta,
        )?);
        self.save_head(old, head, records)?;
        Ok((meta, enqueued))
    }

    #[inline(never)]
    pub fn finish_turn(
        &self,
        intent: FinishTurnIntent,
        procedural_submission: Option<&crate::MemoryProceduralSubmissionCapability>,
    ) -> Result<V32FinishTurnReport> {
        if procedural_submission.is_some()
            || intent.learning_input.as_deref().is_some_and(|input| {
                input.has_authorized_content() || !input.agent_tool_feedback.is_empty()
            })
        {
            return Err(proc_err(
                ProceduralLearningSdkOperation::FinalizeTurn,
                ProceduralLearningErrorKeyV1::CapabilityUnavailable,
            ));
        }
        let (report, _, _) = self.finish_turn_ref(&intent, None)?;
        Ok(*report.expect("non-replayed finish_turn"))
    }

    #[inline(never)]
    pub(super) fn finish_turn_ref(
        &self,
        intent: &FinishTurnIntent,
        durable: Option<&EspDurableOp<'_>>,
    ) -> Result<(
        Option<Box<V32FinishTurnReport>>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        const OP: &str = "write.turn.finish";
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_esp_space(OP, &intent.key.memory_space_id)?;
        intent.validate()?;
        let guard = self.config.store.transcript_guard()?;
        if let Some(op) = durable {
            if let Some(existing) = self.check_esp_durable_replay(op)? {
                return Ok((None, Some(existing), true));
            }
        }
        let now = if intent.now_secs == 0 {
            self.config.clock.now_secs().max(1)
        } else {
            intent.now_secs
        };
        let old = self.read_head(&intent.key)?;
        let receipt = self
            .receipt(&intent.key, &intent.turn_id)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_not_found"))?;
        let seq = receipt.sequence;
        let skey = self.seq_key(&intent.key, seq);
        let mut stored = self
            .load_stored_turn_raw_boxed(&skey, usize::MAX)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_record_missing"))?;
        old.authorize_stored_turn(&stored, seq, &intent.turn_id)?;
        if let TurnPhase::Settled(existing) = stored.head.turn_phase() {
            if existing == intent.terminal_status {
                let rep = self.finish_turn_replay_boxed(intent, &old, &skey, stored, now)?;
                let mor = if let Some(op) = durable {
                    let mut mor_recs = Vec::with_capacity(1);
                    let r = self.stage_esp_durable_receipt(op, false, now, &mut mor_recs)?;
                    self.config.store.commit_records(
                        &format!("mor-noop:{}", op.identity.storage_key()),
                        mor_recs,
                        Vec::new(),
                    )?;
                    Some(r)
                } else {
                    None
                };
                return Ok((Some(rep), mor, false));
            }
            return Err(Error::conflict(STAGE, "turn_already_settled_differently"));
        }
        let mut header = Self::header_from_stored_boxed(&stored)?;
        let mut head = old.clone();
        let mut records = Vec::new();
        let (all_items, synth) = self.finish_turn_collect_items_esp(
            intent,
            &mut head,
            seq,
            &mut stored,
            &mut header,
            now,
            &mut records,
        )?;
        self.validate_esp_v32_learning_and_receipt(intent, &mut header)?;
        self.stage_esp_superseded_previous_turn(intent, &header, &mut head, now, &mut records)?;
        let (settled_at, digest, evidence) = self.prepare_finish_turn_seal_boxed(
            intent,
            &stored.head.session_chat_id,
            &mut header,
            &all_items,
            now,
        )?;
        let (rec, stored_digest, permits) = self.finish_turn_seal_stored_esp(
            intent,
            &skey,
            stored,
            &header,
            &all_items,
            settled_at,
            digest,
            evidence,
            &mut records,
        )?;
        drop(all_items);
        self.stage_esp_v32_soul_l0_and_swc(&header, &rec, now, &mut records)?;
        let (meta, enqueued) = self.finish_turn_finalize_head_and_meta_esp(
            intent,
            &old,
            &mut head,
            seq,
            &rec,
            stored_digest,
            permits,
            now,
            &mut records,
        )?;
        drop(rec);
        drop(old);
        drop(head);
        let mut_count = records.len();
        let tx_id = format!("v32-finish-{}", intent.turn_id);
        let ev = self.make_store_event(
            "tx-finish",
            MemoryStoreEventKind::MemoryWrite,
            NS_TX_TURN,
            &skey,
        );
        let ev_id = ev.event_id.clone();
        let mor_receipt = match durable {
            Some(op) => Some(self.stage_esp_durable_receipt(op, true, now, &mut records)?),
            None => None,
        };
        self.config
            .store
            .commit_records(&tx_id, records, vec![ev])?;
        *self
            .last_conversation_id
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(intent.key.conversation_id.clone());
        drop(guard);
        if enqueued {
            self.notify_wake_sinks();
        }
        let rep =
            Box::new(self.make_esp_mutation_report(tx_id, mut_count, 1, enqueued, vec![ev_id]));
        Ok((
            Some(Self::pack_finish_turn_report_boxed(
                meta, header, synth, permits, rep,
            )),
            mor_receipt,
            false,
        ))
    }

    #[inline(never)]
    fn build_finish_intent_boxed(
        begin: &BeginTurnIntent,
        terminal_status: TurnTerminalStatus,
        execution_observation: Option<Box<TurnExecutionObservation>>,
        learning_input: Option<Box<PostTurnLearningInputV3>>,
        now_secs: u64,
    ) -> Box<FinishTurnIntent> {
        Box::new(FinishTurnIntent {
            key: begin.key.clone(),
            turn_id: begin.turn_id.clone(),
            terminal_status,
            execution_observation,
            learning_input,
            selection_receipt_id: None,
            now_secs,
        })
    }

    #[inline(never)]
    fn finalize_atomic_admit_items_esp(
        &self,
        begin: &BeginTurnIntent,
        follow_up_items: &[TranscriptItemInput],
        terminal_status: TurnTerminalStatus,
        head: &mut Head,
        now: u64,
    ) -> Result<Box<EspAtomicAdmittedTurn>> {
        let turn_seq = head.next()?;
        let mut header = self.init_begin_turn_header_boxed(begin, turn_seq, now);
        let budget = self.shared_runtime_budget().transcript_governance_budget;
        let admitted_initial = admit_turn_items_batch(
            &mut header,
            &begin.initial_items,
            head.next_item_seq.saturating_add(1),
            &[],
            &[],
            &budget,
            now,
        )?;
        if !admitted_initial.blobs.is_empty() {
            return Err(Error::config_code(STAGE, "blob_plane_unavailable_on_esp"));
        }
        let mut all_items = admitted_initial.items;
        if !follow_up_items.is_empty() {
            let next_seq = header
                .last_item_seq
                .saturating_add(1)
                .max(head.next_item_seq.saturating_add(1));
            let admitted_follow = admit_turn_items_batch(
                &mut header,
                follow_up_items,
                next_seq,
                &[],
                &[],
                &budget,
                now,
            )?;
            if !admitted_follow.blobs.is_empty() {
                return Err(Error::config_code(STAGE, "blob_plane_unavailable_on_esp"));
            }
            all_items.extend(admitted_follow.items);
        }
        head.last = turn_seq;
        head.next_item_seq = header.last_item_seq.max(head.next_item_seq);
        let mut synth = Vec::new();
        if !header.open_tool_call_ids.is_empty() {
            if terminal_status == TurnTerminalStatus::Completed {
                return Err(Error::conflict(STAGE, "open_tool_calls_remaining"));
            }
            let actor = header.actor.clone();
            synth = build_interrupted_orphan_tool_results_with_items(
                &mut header,
                &all_items,
                head.next_item_seq.saturating_add(1),
                now,
                &actor,
            )?;
            if let Some(last) = synth.last() {
                head.next_item_seq = last.item_seq;
                all_items.extend(synth.iter().cloned());
            }
        }
        Ok(Box::new(EspAtomicAdmittedTurn {
            turn_seq,
            header,
            all_items,
            synth,
        }))
    }

    #[inline(never)]
    fn finalize_atomic_pack_and_build_stored_esp(
        &self,
        begin: &BeginTurnIntent,
        header: &TranscriptTurnHeader,
        turn_seq: u64,
        all_items: &[TranscriptItemRecord],
        now: u64,
        records: &mut Vec<CompactMutation>,
    ) -> Result<Box<CompactStoredTurnV1>> {
        let hkey = self.head_key(&begin.key);
        let compact: Vec<_> = all_items.iter().map(compact_from_transcript_item).collect();
        let (chunk_count, chunk_muts) = pack_turn_item_chunks(&hkey, turn_seq, 0, None, compact)?;
        records.extend(chunk_muts);
        Ok(self.build_begin_stored_turn_boxed(
            begin,
            header,
            turn_seq,
            chunk_count,
            Vec::new(),
            now,
        ))
    }

    #[inline(never)]
    fn finalize_unified_turn_atomic_esp(
        &self,
        begin: &BeginTurnIntent,
        follow_up_items: &[TranscriptItemInput],
        finish: &FinishTurnIntent,
    ) -> Result<Box<V32FinishTurnReport>> {
        const OP: &str = "write.turn.finalize";
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_esp_space(OP, &begin.key.memory_space_id)?;
        begin.validate()?;
        finish.validate()?;
        if begin.mounted_relationship_id.as_deref().is_some_and(|id| {
            Some(id)
                != self
                    .config
                    .fact_partition
                    .scope()
                    .relationship()
                    .map(|edge| edge.relationship_id.as_str())
        }) {
            return Err(Error::conflict(STAGE, "relationship_mismatch"));
        }
        if begin.supersedes_turn_id.as_deref() == Some(begin.turn_id.as_str()) {
            return Err(Error::config_code(STAGE, "turn_cannot_supersede_itself"));
        }
        let guard = self.config.store.transcript_guard()?;
        let now = finish.now_secs;
        let old = self.read_head(&begin.key)?;
        if self.receipt(&begin.key, &begin.turn_id)?.is_some() {
            return Err(Error::conflict(
                STAGE,
                "turn_id_already_exists_in_finalize_unified_turn",
            ));
        }
        let mut head = old.clone();
        let mut records = Vec::new();
        if head.active_turn_id.is_some() {
            match begin.stale_open_turn_policy {
                StaleOpenTurnPolicy::Reject => {
                    return Err(Error::conflict(STAGE, "active_open_turn_already_exists"));
                }
                StaleOpenTurnPolicy::AutoInterrupt => {
                    let _ = self.auto_interrupt_open_turn_esp(&mut head, now, &mut records)?;
                }
            }
        }
        let EspAtomicAdmittedTurn {
            turn_seq,
            mut header,
            all_items,
            synth,
        } = *self.finalize_atomic_admit_items_esp(
            begin,
            follow_up_items,
            finish.terminal_status,
            &mut head,
            now,
        )?;
        self.validate_esp_v32_learning_and_receipt(finish, &mut header)?;
        self.stage_esp_superseded_previous_turn(finish, &header, &mut head, now, &mut records)?;
        let stored = self.finalize_atomic_pack_and_build_stored_esp(
            begin,
            &header,
            turn_seq,
            &all_items,
            now,
            &mut records,
        )?;
        let skey = self.seq_key(&begin.key, turn_seq);
        let (settled_at, digest, evidence) = self.prepare_finish_turn_seal_boxed(
            finish,
            &stored.head.session_chat_id,
            &mut header,
            &all_items,
            now,
        )?;
        let (rec, stored_digest, permits) = self.finish_turn_seal_stored_esp(
            finish,
            &skey,
            stored,
            &header,
            &all_items,
            settled_at,
            digest,
            evidence,
            &mut records,
        )?;
        drop(all_items);
        self.stage_esp_v32_soul_l0_and_swc(&header, &rec, now, &mut records)?;
        let (meta, enqueued) = self.finish_turn_finalize_head_and_meta_esp(
            finish,
            &old,
            &mut head,
            turn_seq,
            &rec,
            stored_digest,
            permits,
            now,
            &mut records,
        )?;
        drop(rec);
        drop(old);
        drop(head);
        let mut_count = records.len();
        let tx_id = format!("v32-finalize-{}", finish.turn_id);
        let ev = self.make_store_event(
            "tx-finalize",
            MemoryStoreEventKind::MemoryWrite,
            NS_TX_TURN,
            &skey,
        );
        let ev_id = ev.event_id.clone();
        self.config
            .store
            .commit_records(&tx_id, records, vec![ev])?;
        *self
            .last_conversation_id
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(finish.key.conversation_id.clone());
        drop(guard);
        if enqueued {
            self.notify_wake_sinks();
        }
        let rep =
            Box::new(self.make_esp_mutation_report(tx_id, mut_count, 1, enqueued, vec![ev_id]));
        Ok(Self::pack_finish_turn_report_boxed(
            meta, header, synth, permits, rep,
        ))
    }

    #[inline(never)]
    pub fn finalize_unified_turn(
        &self,
        begin: BeginTurnIntent,
        follow_up_items: Vec<TranscriptItemInput>,
        terminal_status: TurnTerminalStatus,
        execution_observation: Option<Box<TurnExecutionObservation>>,
        learning_input: Option<Box<PostTurnLearningInputV3>>,
        procedural_submission: Option<&crate::MemoryProceduralSubmissionCapability>,
    ) -> Result<V32FinishTurnReport> {
        if procedural_submission.is_some()
            || learning_input.as_deref().is_some_and(|input| {
                input.has_authorized_content() || !input.agent_tool_feedback.is_empty()
            })
        {
            return Err(proc_err(
                ProceduralLearningSdkOperation::FinalizeTurn,
                ProceduralLearningErrorKeyV1::CapabilityUnavailable,
            ));
        }
        let now_secs = if begin.now_secs == 0 {
            self.config.clock.now_secs().max(1)
        } else {
            begin.now_secs
        };
        let finish = Self::build_finish_intent_boxed(
            &begin,
            terminal_status,
            execution_observation,
            learning_input,
            now_secs,
        );
        let report = self.finalize_unified_turn_atomic_esp(&begin, &follow_up_items, &finish)?;
        Ok(*report)
    }
}

struct EspAtomicAdmittedTurn {
    turn_seq: u64,
    header: Box<TranscriptTurnHeader>,
    all_items: Vec<TranscriptItemRecord>,
    synth: Vec<TranscriptItemRecord>,
}

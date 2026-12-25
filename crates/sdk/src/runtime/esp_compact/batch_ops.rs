use bm_core::memory::{
    distill_episodic_pulse_from_turn, effective_continuity_relationship_id,
    subject_working_continuity_key, CanonicalTurnDelta, ConversationKey, EpisodicContinuityPulseV1,
    MemoryTurnDeliveryStatus, SubjectWorkingContinuityV1, TranscriptCommitReport,
    TranscriptLifecycleTransition, MAX_WORKING_CONTINUITY_PULSES_ESP,
    MAX_WORKING_CONTINUITY_SYSTEM_PULSES_ESP, SUBJECT_WORKING_CONTINUITY_NAMESPACE,
};
use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleOperation, RuntimeLifecycleTrigger,
};
use bm_core::{Error, Result};

use super::governance_maint::NS_GOV_JOB;
use super::store::CompactEspStore;
use super::store::CompactMutation;
use super::MemoryRuntime;
use crate::store_internal::event::MemoryStoreEventKind;
use crate::{
    MemoryConsolidationReport, MemoryConsolidationState, MemoryProceduralLearningIntentReport,
    MemoryTurnBatchFinalizeReport, MemoryTurnBatchFinalizeRequest, MemoryTurnFinalizeRequest,
};

const MAX_ESP_BATCH_FINALIZE_TURNS: usize = 16;
const MAX_ESP_WORKING_CONTINUITY_CHARS: usize = 480;

impl MemoryRuntime {
    pub(super) fn active_human_actor_id(&self) -> Option<&str> {
        let actor = self.config.scoped_runtime.actor_subject_id.as_str();
        let mounted = self.config.scoped_runtime.mounted_subject_id.as_str();
        (actor != mounted).then_some(actor)
    }

    pub(super) fn active_continuity_relationship_id(&self) -> Option<&str> {
        effective_continuity_relationship_id(
            &self.config.scoped_runtime.mounted_subject_id,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
            self.config.scoped_runtime.relationship_scope.as_ref(),
        )
    }

    pub(super) fn distill_esp_pulse_for_turn(
        &self,
        key: &ConversationKey,
        delta: &CanonicalTurnDelta,
        sequence: u64,
        now: u64,
    ) -> Option<EpisodicContinuityPulseV1> {
        let rel_id = self.active_continuity_relationship_id();
        let mut pulse = distill_episodic_pulse_from_turn(
            key,
            delta,
            sequence,
            rel_id,
            now,
            self.subject_registry().learning_controls(self.subject_id()),
        )?;
        if pulse.actor_speaker_id.as_deref() == Some("user") {
            if let Some(actor_id) = self.active_human_actor_id() {
                pulse.actor_speaker_id = Some(actor_id.to_owned());
            }
        }
        Some(pulse)
    }

    fn continuity_partition_key(&self) -> String {
        subject_working_continuity_key(
            &self.config.memory_space_id,
            self.config.fact_partition.digest(),
        )
    }

    pub(super) fn build_swc_redo_for_pulses(
        &self,
        pulses: Vec<EpisodicContinuityPulseV1>,
    ) -> Result<Option<CompactMutation>> {
        if pulses.is_empty() {
            return Ok(None);
        }
        let swc_key = self.continuity_partition_key();
        let mut swc = self
            .config
            .store
            .get_json::<SubjectWorkingContinuityV1>(SUBJECT_WORKING_CONTINUITY_NAMESPACE, &swc_key)?
            .unwrap_or_else(|| {
                SubjectWorkingContinuityV1::new(
                    &self.config.memory_space_id,
                    &self.config.subject_id,
                )
            });
        for p in pulses {
            swc.record_pulse(
                p,
                MAX_WORKING_CONTINUITY_PULSES_ESP,
                MAX_WORKING_CONTINUITY_SYSTEM_PULSES_ESP,
            );
        }
        Ok(Some(CompactEspStore::put_json_serialized(
            SUBJECT_WORKING_CONTINUITY_NAMESPACE,
            &swc_key,
            &swc,
        )?))
    }

    pub(super) fn build_swc_withdrawal_redo(
        &self,
        key: &ConversationKey,
        transition: TranscriptLifecycleTransition,
        id: Option<&str>,
        now: u64,
    ) -> Result<Option<CompactMutation>> {
        if !matches!(
            transition,
            TranscriptLifecycleTransition::Mask | TranscriptLifecycleTransition::DeleteRaw
        ) {
            return Ok(None);
        }
        let swc_key = self.continuity_partition_key();
        let Some(mut swc) = self.config.store.get_json::<SubjectWorkingContinuityV1>(
            SUBJECT_WORKING_CONTINUITY_NAMESPACE,
            &swc_key,
        )?
        else {
            return Ok(None);
        };
        let ids: Vec<String> = swc
            .pulses
            .iter()
            .filter(|p| {
                p.source_channel_id == key.channel_id
                    && p.source_conversation_id == key.conversation_id
                    && id.is_none_or(|id| id == p.source_turn_id)
            })
            .map(|p| p.source_turn_id.clone())
            .collect();
        let targets: Vec<_> = ids
            .iter()
            .map(|id| {
                (
                    key.channel_id.as_str(),
                    key.conversation_id.as_str(),
                    id.as_str(),
                )
            })
            .collect();
        if !swc.withdraw_turns(&targets, now) {
            return Ok(None);
        }
        Ok(Some(CompactEspStore::put_json_serialized(
            SUBJECT_WORKING_CONTINUITY_NAMESPACE,
            &swc_key,
            &swc,
        )?))
    }

    pub(super) fn load_filtered_working_continuity_prose(
        &self,
        include_same_conversation: bool,
        max_pulses: usize,
        max_chars: usize,
        private_depth_allowed: bool,
    ) -> Result<Option<String>> {
        let runtime_private_allowed =
            self.config.privacy_policy.prompt_projection_allowed && private_depth_allowed;
        if !runtime_private_allowed || max_pulses == 0 {
            return Ok(None);
        }
        let swc_key = self.continuity_partition_key();
        let Some(mut swc) = self.config.store.get_json::<SubjectWorkingContinuityV1>(
            SUBJECT_WORKING_CONTINUITY_NAMESPACE,
            &swc_key,
        )?
        else {
            return Ok(None);
        };
        let pulses = std::mem::take(&mut swc.pulses);
        for pulse in pulses {
            let key = ConversationKey::new(
                &self.config.memory_space_id,
                &pulse.source_channel_id,
                &pulse.source_conversation_id,
            )?;
            if self.continuity_source_active(
                self.read_head(&key)?.as_ref(),
                &pulse.source_turn_id,
                pulse.source_sequence,
            )? {
                swc.pulses.push(pulse);
            }
        }
        let rel_id = self.active_continuity_relationship_id();
        Ok(swc.render_continuity_prose(
            &self.config.scope.channel,
            self.config.scope.conversation_id_or_chat_id(),
            include_same_conversation,
            self.active_human_actor_id(),
            rel_id,
            runtime_private_allowed,
            max_pulses,
            max_chars.min(MAX_ESP_WORKING_CONTINUITY_CHARS),
        ))
    }
}

struct EspBatchAccumulator {
    first_key: ConversationKey,
    before: Box<super::transcript_head::Head>,
    head: Box<super::transcript_head::Head>,
    now: u64,
    redo_records: Vec<CompactMutation>,
    events: Vec<crate::store_internal::event::MemoryStoreEvent>,
    pulses: Vec<EpisodicContinuityPulseV1>,
    turn_reports: Vec<TranscriptCommitReport>,
    committed_count: usize,
    replayed_count: usize,
    latest_delivered: Option<(usize, String, u64, String)>,
    combined_candidates: Vec<String>,
    combined_tool_calls: u32,
}

impl MemoryRuntime {
    #[inline(never)]
    pub fn finalize_turn_batch(
        &self,
        mut request: MemoryTurnBatchFinalizeRequest,
    ) -> Result<MemoryTurnBatchFinalizeReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("finalize_turn_batch", self.capabilities.write)?;
        if let Some(names) = &self.config.names {
            for item in &mut request.items {
                names.bind_turn(&self.config.scoped_runtime, &mut item.turn);
            }
        }
        Self::validate_esp_batch_items(&request.items)?;
        let guard = self.config.store.transcript_guard()?;
        let mut acc = self.init_esp_batch_accumulator(&request)?;
        for (index, item) in request.items.iter().enumerate() {
            self.process_esp_batch_item(&mut acc, item, index)?;
        }
        let pulses_recorded = acc.pulses.len();
        let committed_count = acc.committed_count;
        let replayed_count = acc.replayed_count;
        let first_turn_id = request.items[0].turn.turn_id.clone();
        let (consolidation, turn_reports, conv_id) =
            self.commit_esp_batch_accumulator(acc, &first_turn_id, &mut request)?;
        if committed_count > 0 {
            *self
                .last_conversation_id
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(conv_id);
        }
        drop(guard);
        if committed_count > 0 {
            self.notify_wake_sinks();
        }
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::SdkCall,
            request.mode_input,
            if committed_count > 0 {
                RuntimeLifecycleEffect::RecordOperatorAction
            } else {
                RuntimeLifecycleEffect::Noop
            },
            committed_count > 0,
            "turn_batch_finalized",
        );
        Ok(Box::new(MemoryTurnBatchFinalizeReport {
            committed_count,
            replayed_count,
            turn_reports,
            working_continuity_pulses_recorded: pulses_recorded,
            memory_consolidation: consolidation,
            procedural_learning: MemoryProceduralLearningIntentReport {
                state: MemoryConsolidationState::NotScheduled,
                job_id: None,
                reason: "procedural_worker_disabled_on_esp".to_owned(),
            },
            lifecycle_report,
        })
        .into_inner_compat())
    }

    #[inline(never)]
    fn validate_esp_batch_items(items: &[crate::MemoryTurnBatchFinalizeItem]) -> Result<()> {
        if items.is_empty() || items.len() > MAX_ESP_BATCH_FINALIZE_TURNS {
            return Err(Error::invalid_input(
                "finalize_turn_batch",
                "ESP batch turn count must be between 1 and 16",
            ));
        }
        for i in 0..items.len() {
            for j in (i + 1)..items.len() {
                if items[i].turn.turn_id == items[j].turn.turn_id {
                    return Err(Error::invalid_input(
                        "finalize_turn_batch",
                        "duplicate turn_id inside finalize_turn_batch request",
                    ));
                }
            }
        }
        Ok(())
    }

    #[inline(never)]
    fn init_esp_batch_accumulator(
        &self,
        request: &MemoryTurnBatchFinalizeRequest,
    ) -> Result<Box<EspBatchAccumulator>> {
        let first_key =
            ConversationKey::from_delta(&self.config.memory_space_id, &request.items[0].turn)?;
        let head = self.read_head(&first_key)?;
        Ok(Box::new(EspBatchAccumulator {
            first_key,
            before: head.clone(),
            head,
            now: self.config.clock.now_secs().max(1),
            redo_records: Vec::new(),
            events: Vec::new(),
            pulses: Vec::new(),
            turn_reports: Vec::with_capacity(request.items.len()),
            committed_count: 0,
            replayed_count: 0,
            latest_delivered: None,
            combined_candidates: Vec::new(),
            combined_tool_calls: 0,
        }))
    }

    #[inline(never)]
    fn process_esp_batch_item(
        &self,
        acc: &mut EspBatchAccumulator,
        item: &crate::MemoryTurnBatchFinalizeItem,
        index: usize,
    ) -> Result<()> {
        let key = Box::new(ConversationKey::from_delta(
            &self.config.memory_space_id,
            &item.turn,
        )?);
        if *key != acc.first_key {
            return Err(Error::invalid_input(
                "finalize_turn_batch",
                "all turns in a batch must belong to the same conversation",
            ));
        }
        let evidence = self.verify_and_build_learning_evidence(&item.turn, &item.learning)?;
        let input = self.input_digest(&item.turn, &[], Some(&evidence))?;
        if let Some(existing) = self.check_receipt(&acc.head, &item.turn.turn_id, &input)? {
            acc.replayed_count += 1;
            acc.turn_reports.push(TranscriptCommitReport {
                key: *key,
                turn_id: item.turn.turn_id.clone(),
                sequence: existing.sequence,
                committed: false,
                before_count: acc.head.last as usize,
                after_count: acc.head.last as usize,
                skipped_reason: Some("duplicate_turn_id".to_owned()),
            });
            return Ok(());
        }
        self.append_new_esp_batch_turn(acc, key, item, index, evidence, input)
    }

    #[inline(never)]
    fn append_new_esp_batch_turn(
        &self,
        acc: &mut EspBatchAccumulator,
        key: Box<ConversationKey>,
        item: &crate::MemoryTurnBatchFinalizeItem,
        index: usize,
        evidence: Box<bm_core::memory::PostTurnLearningEvidenceV3>,
        input: String,
    ) -> Result<()> {
        let before_count = acc.head.last as usize;
        let before_msgs = acc
            .head
            .messages
            .min(bm_core::memory::MAX_SESSION_ENTRIES as u64) as usize;
        let (prepared_messages, sess) = bm_core::memory::prepare_canonical_turn_session_commit(
            before_msgs,
            &key,
            &item.turn,
            acc.now,
        );
        if !sess.committed {
            acc.turn_reports.push(TranscriptCommitReport {
                key: *key,
                turn_id: item.turn.turn_id.clone(),
                sequence: acc.head.last,
                committed: false,
                before_count,
                after_count: before_count,
                skipped_reason: sess.skipped_reason,
            });
            return Ok(());
        }
        let next_seq = acc.head.next()?;
        let record = self.build_turn_record_boxed(
            &key,
            next_seq,
            &item.turn,
            &prepared_messages,
            &sess.committed_messages,
            Vec::new(),
            Some(evidence),
            acc.now,
        )?;
        let tkey = self.seq_key(&key, next_seq);
        let (tx_digest, puts) = self.turn_records(&key, &record, input)?;
        acc.head.append(&record, &tx_digest)?;
        acc.redo_records.extend(puts);
        acc.events.push(self.make_store_event(
            "tx-batch-commit",
            MemoryStoreEventKind::MemoryWrite,
            super::turn_transcript_ops::NS_TX_TURN,
            &tkey,
        ));
        if let Some(p) = self.distill_esp_pulse_for_turn(&key, &item.turn, next_seq, acc.now) {
            acc.pulses.push(p);
        }
        acc.combined_candidates
            .extend(item.turn.candidate_ids.iter().cloned());
        acc.combined_tool_calls = acc
            .combined_tool_calls
            .saturating_add(item.learning.tool_call_count);
        if item.turn.delivery_status == MemoryTurnDeliveryStatus::Delivered {
            acc.latest_delivered = Some((index, record.turn_id.clone(), next_seq, tx_digest));
        }
        acc.committed_count += 1;
        acc.turn_reports.push(TranscriptCommitReport {
            key: *key,
            turn_id: item.turn.turn_id.clone(),
            sequence: next_seq,
            committed: true,
            before_count,
            after_count: acc.head.last as usize,
            skipped_reason: None,
        });
        Ok(())
    }

    #[inline(never)]
    fn take_latest_delivered(
        batch: &mut MemoryTurnBatchFinalizeRequest,
        index: usize,
    ) -> Box<MemoryTurnFinalizeRequest> {
        let item = batch.items.swap_remove(index);
        Box::new(MemoryTurnFinalizeRequest {
            turn: item.turn,
            learning: item.learning,
            pressure: batch.pressure,
            mode_input: batch.mode_input,
        })
    }
    #[inline(never)]
    fn commit_esp_batch_accumulator(
        &self,
        mut acc: Box<EspBatchAccumulator>,
        first_turn_id: &str,
        request: &mut MemoryTurnBatchFinalizeRequest,
    ) -> Result<(
        MemoryConsolidationReport,
        Vec<TranscriptCommitReport>,
        String,
    )> {
        let consolidation = if acc.committed_count > 0 {
            self.save_head(&acc.before, &mut acc.head, &mut acc.redo_records)?;
            let pulses = std::mem::take(&mut acc.pulses);
            if let Some(swc_rec) = self.build_swc_redo_for_pulses(pulses)? {
                acc.redo_records.push(swc_rec);
            }
            if let Some((index, last_tid, last_seq, last_digest)) = acc.latest_delivered.take() {
                let mut gov_req = Self::take_latest_delivered(request, index);
                gov_req.turn.candidate_ids = std::mem::take(&mut acc.combined_candidates);
                gov_req.learning.tool_call_count = acc.combined_tool_calls;
                if let Some(inward_rec) = self.build_l0_inward_redo_record(&gov_req, acc.now)? {
                    acc.redo_records.push(inward_rec);
                }
                let (job_rec, jid) = self.build_delivered_gov_job_record(
                    &gov_req,
                    &acc.first_key,
                    &last_tid,
                    last_seq,
                    last_digest,
                    acc.now,
                )?;
                acc.redo_records.push(job_rec);
                self.config.store.commit_records(
                    &format!("tx-batch-{last_tid}"),
                    acc.redo_records,
                    acc.events,
                )?;
                MemoryConsolidationReport {
                    state: MemoryConsolidationState::Queued,
                    job_id: Some(jid),
                    reason: "queued_coalesced_batch_governance".to_owned(),
                }
            } else {
                self.config.store.commit_records(
                    &format!("tx-batch-{first_turn_id}"),
                    acc.redo_records,
                    acc.events,
                )?;
                MemoryConsolidationReport {
                    state: MemoryConsolidationState::NotScheduled,
                    job_id: None,
                    reason: "batch_not_delivered".to_owned(),
                }
            }
        } else {
            let _ = NS_GOV_JOB;
            MemoryConsolidationReport {
                state: MemoryConsolidationState::NotScheduled,
                job_id: None,
                reason: "batch_replayed_duplicate".to_owned(),
            }
        };
        Ok((
            consolidation,
            acc.turn_reports,
            acc.first_key.conversation_id,
        ))
    }
}

trait BoxInnerCompat<T> {
    fn into_inner_compat(self) -> T;
}
impl<T> BoxInnerCompat<T> for Box<T> {
    #[inline(always)]
    fn into_inner_compat(self) -> T {
        *self
    }
}

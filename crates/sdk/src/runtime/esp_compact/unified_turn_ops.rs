//! Unified v32 turn-lifecycle primitives for `target-esp` (Batch U4).
//!
//! Exposes `create_conversation`, `update_conversation_meta`, `begin_turn`,
//! `append_turn_items`, `finish_turn`, and `finalize_unified_turn` with exact
//! SDK API parity, `tx_item` 3.5 KiB chunk packing, and Xtensa stack-frame isolation.

use bm_core::memory::{
    admit_turn_items_batch, build_interrupted_orphan_tool_results_with_items,
    compute_canonical_turn_digest_v3, ActorAttribution, AppendTurnItemsIntent, BeginTurnIntent,
    ConversationMeta, MemoryMutationReceipt, MemoryTurnDeliveryStatus, StaleOpenTurnPolicy,
    TranscriptItemRecord, TranscriptLifecycleState, TranscriptRedactionState, TranscriptTurnHeader,
    TurnPhase, TurnTerminalStatus,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::ops::{V32AppendTurnItemsReport, V32BeginTurnReport};
use crate::store_internal::event::MemoryStoreEventKind;
use crate::store_internal::mutation::StoreMutationBatchReport;

use super::compact_turn_doc::{
    into_turn_record_boxed, put_stored_turn_boxed, CompactStoredTurnV1, CompactTurnBodyV1,
    CompactTurnHeadV1, CompactTurnV32ExtV1,
};
use super::compact_turn_items::{
    compact_from_transcript_item, pack_turn_item_chunks, CompactTurnItemChunkV1, NS_TX_META,
};
use super::store::{CompactEspStore, CompactMutation};
use super::transcript_head::{Head, TurnReceipt, NS_TURN_ID};
use super::turn_transcript_ops::NS_TX_TURN;
use super::unified_turn_durable::EspDurableOp;
use super::MemoryRuntime;

const STAGE: &str = "esp_unified_transcript";

impl MemoryRuntime {
    #[inline(never)]
    pub(super) fn load_tail_chunk_boxed(
        &self,
        head_hash: &str,
        turn_seq: u64,
        chunk_count: u16,
    ) -> Result<Option<Box<CompactTurnItemChunkV1>>> {
        if chunk_count == 0 {
            return Ok(None);
        }
        self.load_turn_chunk_boxed(head_hash, turn_seq, chunk_count - 1, usize::MAX)
            .map(Some)
    }

    #[inline(never)]
    pub(super) fn auto_interrupt_open_turn_esp(
        &self,
        head: &mut Head,
        now: u64,
        records: &mut Vec<CompactMutation>,
    ) -> Result<Option<String>> {
        let Some(open_id) = head.active_turn_id.clone() else {
            return Ok(None);
        };
        let seq = head.active_turn_seq;
        let skey = self.seq_key(&head.key, seq);
        let hkey = self.head_key(&head.key);
        let mut stored = self
            .load_stored_turn_raw_boxed(&skey, usize::MAX)?
            .ok_or_else(|| Error::config_code(STAGE, "active_open_turn_missing"))?;
        let mut header = Self::header_from_stored_boxed(&stored)?;
        let existing_items = self.load_all_turn_items_esp(&head.key, &stored)?;
        let next_seq = head.next_item_seq.saturating_add(1);
        let actor = header.actor.clone();
        let synth = build_interrupted_orphan_tool_results_with_items(
            &mut header,
            &existing_items,
            next_seq,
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
        let mut all_items = existing_items;
        all_items.extend(synth);
        header.turn_phase = TurnPhase::Settled(TurnTerminalStatus::InterruptedByCrash);
        header.settled_at = Some(now);
        header.updated_at = header.updated_at.max(now);
        let digest = compute_canonical_turn_digest_v3(&header, &all_items)?;
        stored.head.set_turn_phase(header.turn_phase);
        stored.head.delivery_status = MemoryTurnDeliveryStatus::IncompleteStream;
        stored.head.canonical_turn_digest = digest;
        stored.head.first_item_seq = header.first_item_seq;
        stored.head.last_item_seq = header.last_item_seq;
        stored.head.item_count = header.item_count as u32;
        stored.head.updated_at = header.updated_at;
        let ext = stored
            .head
            .v32_ext
            .get_or_insert_with(|| Box::new(CompactTurnV32ExtV1::default()));
        ext.open_tool_call_ids.clear();
        self.stage_append_cleanup(
            &head.key,
            seq,
            std::mem::take(&mut ext.append_pages),
            records,
        )?;
        ext.open_seen_tool_call_ids.clear();
        ext.tool_result_digests.clear();
        ext.settled_at = Some(now.max(header.created_at));
        let turn_put = put_stored_turn_boxed(&skey, &stored)?;
        let stored_digest = match &turn_put {
            CompactMutation::PutJson { raw_json, .. } => {
                format!("sha256:{:x}", Sha256::digest(raw_json))
            }
            _ => unreachable!(),
        };
        records.push(turn_put);
        records.push(self.put_v32_turn_receipt_record(
            &head.key,
            &open_id,
            seq,
            stored_digest.clone(),
        )?);
        let mut rec = into_turn_record_boxed(*stored)?;
        for item in &all_items {
            let c = compact_from_transcript_item(item);
            super::compact_turn_items::append_compact_item_to_session_parts(
                &c,
                &rec.turn_id,
                &rec.actor,
                &mut rec.input_messages,
                &mut rec.assistant_messages,
            );
        }
        head.active_turn_id = None;
        head.active_turn_seq = 0;
        head.record_settled_turn(&rec, &stored_digest)?;
        Ok(Some(open_id))
    }

    #[inline(never)]
    fn begin_turn_replay_boxed(
        &self,
        intent: &BeginTurnIntent,
        old: &Head,
        seq: u64,
        now: u64,
    ) -> Result<Box<V32BeginTurnReport>> {
        let skey = self.seq_key(&intent.key, seq);
        let stored = self
            .load_stored_turn_raw_boxed(&skey, usize::MAX)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_record_missing"))?;
        old.authorize_stored_turn(&stored, seq, &intent.turn_id)?;
        if seq < old.visible_start()
            || stored.head.redaction_state != TranscriptRedactionState::RawAvailable
        {
            return Err(Error::not_found(STAGE, "turn not found"));
        }
        let items = self.load_all_turn_items_esp(&intent.key, &stored)?;
        if items
            .iter()
            .any(|item| item.redaction_state != TranscriptRedactionState::RawAvailable)
        {
            return Err(Error::not_found(STAGE, "turn not found"));
        }
        let mut header = Self::header_from_stored_boxed(&stored)?;
        let mut probe = self.init_begin_turn_header_boxed(intent, seq, header.created_at);
        let initial = admit_turn_items_batch(
            &mut probe,
            &intent.initial_items,
            header.first_item_seq.max(1),
            &[],
            &[],
            &self.shared_runtime_budget().transcript_governance_budget,
            header.created_at,
        )?;
        if header.parent_turn_id != intent.parent_turn_id
            || header.supersedes_turn_id != intent.supersedes_turn_id
            || !items.starts_with(&initial.items)
        {
            return Err(Error::conflict(
                STAGE,
                "turn_id_already_exists_with_divergent_initial_input",
            ));
        }
        let has_obs = stored
            .head
            .v32_ext
            .as_deref()
            .is_some_and(|e| e.has_execution_observation);
        drop(stored);
        header.execution_observation = self.load_turn_observation_boxed(&skey, has_obs)?;
        let meta = self.load_or_init_meta_boxed(&intent.key, old, now)?;
        Ok(Self::pack_begin_turn_report_boxed(
            meta,
            header,
            initial.items,
            None,
            true,
            None,
        ))
    }

    #[inline(never)]
    pub(super) fn init_begin_turn_header_boxed(
        &self,
        intent: &BeginTurnIntent,
        turn_seq: u64,
        now: u64,
    ) -> Box<TranscriptTurnHeader> {
        let actor = intent
            .actor
            .clone()
            .unwrap_or_else(|| ActorAttribution::for_subject(&self.config.subject_id))
            .normalized_for_subject(&self.config.subject_id);
        Box::new(TranscriptTurnHeader {
            key: intent.key.clone(),
            mounted_subject_id: self.config.subject_id.clone(),
            turn_id: intent.turn_id.clone(),
            turn_seq,
            first_item_seq: 0,
            last_item_seq: 0,
            item_count: 0,
            turn_phase: TurnPhase::Open,
            lifecycle_state: TranscriptLifecycleState::Active,
            redaction_state: TranscriptRedactionState::RawAvailable,
            parent_turn_id: intent.parent_turn_id.clone(),
            supersedes_turn_id: intent.supersedes_turn_id.clone(),
            open_tool_call_ids: Vec::new(),
            open_seen_tool_call_ids: Vec::new(),
            open_tool_result_digests: Vec::new(),
            actor,
            source: intent.source.clone(),
            source_scope: Some(Box::new(self.config.fact_partition.scope().clone())),
            mounted_relationship_id: intent
                .mounted_relationship_id
                .clone()
                .or_else(|| self.active_continuity_relationship_id().map(str::to_owned)),
            learning_ceiling: self.subject_registry().learning_controls(self.subject_id()),
            factual_admission_revision: 0,
            canonical_turn_digest: None,
            external_content_used: false,
            external_content_manifest: None,
            perception_source_uses: Vec::new(),
            execution_observation: None,
            host_refs: intent.host_refs.clone(),
            learning_evidence: None,
            selection_receipt_id: None,
            created_at: now,
            updated_at: now,
            settled_at: None,
            settled_summary: None,
        })
    }

    #[inline(never)]
    pub(super) fn build_begin_stored_turn_boxed(
        &self,
        intent: &BeginTurnIntent,
        header: &TranscriptTurnHeader,
        turn_seq: u64,
        chunk_count: u16,
        tool_digests: Vec<(String, String)>,
        now: u64,
    ) -> Box<CompactStoredTurnV1> {
        Box::new(CompactStoredTurnV1 {
            head: Box::new(CompactTurnHeadV1 {
                factual_admission_revision: 0,
                key: intent.key.clone(),
                turn_id: intent.turn_id.clone(),
                session_chat_id: self.config.scope.chat_id.clone(),
                canonical_turn_digest: String::new(),
                sequence: turn_seq,
                delivery_status: MemoryTurnDeliveryStatus::UserOnly,
                source: intent.source.clone(),
                subject: self.config.subject_id.clone(),
                source_scope: header.source_scope.clone(),
                learning_ceiling: header.learning_ceiling,
                mounted_relationship_id: header.mounted_relationship_id.clone(),
                actor: header.actor.clone(),
                external_content_used: header.external_content_used,
                lifecycle_state: TranscriptLifecycleState::Active,
                redaction_state: TranscriptRedactionState::RawAvailable,
                created_at: now,
                updated_at: now,
                open: true,
                terminal_status: None,
                item_chunk_count: chunk_count,
                first_item_seq: header.first_item_seq,
                last_item_seq: header.last_item_seq,
                item_count: header.item_count as u32,
                supersedes_turn_id: header.supersedes_turn_id.clone(),
                v32_ext: Some(Box::new(CompactTurnV32ExtV1 {
                    open_tool_call_ids: header.open_tool_call_ids.clone(),
                    open_seen_tool_call_ids: header.open_seen_tool_call_ids.clone(),
                    has_execution_observation: false,
                    append_pages: 0,
                    tool_result_digests: tool_digests,
                    parent_turn_id: header.parent_turn_id.clone(),
                    settled_at: None,
                    selection_receipt_id: header.selection_receipt_id.clone(),
                })),
            }),
            body: Box::new(CompactTurnBodyV1 {
                host_refs: intent.host_refs.clone(),
                ..CompactTurnBodyV1::default()
            }),
            learning_evidence_json: None,
        })
    }

    #[inline(never)]
    fn pack_begin_turn_report_boxed(
        meta: Box<ConversationMeta>,
        header: Box<TranscriptTurnHeader>,
        items: Vec<TranscriptItemRecord>,
        auto_interrupted_turn_id: Option<String>,
        already_committed: bool,
        mutation_report: Option<StoreMutationBatchReport>,
    ) -> Box<V32BeginTurnReport> {
        Box::new(V32BeginTurnReport {
            meta: *meta,
            header: *header,
            items,
            auto_interrupted_turn_id,
            already_committed,
            mutation_report,
        })
    }

    #[inline(never)]
    pub fn begin_turn(&self, intent: BeginTurnIntent) -> Result<V32BeginTurnReport> {
        let (report, _, _) = self.begin_turn_ref(&intent, None)?;
        Ok(*report.expect("non-replayed begin_turn"))
    }

    #[inline(never)]
    pub(super) fn begin_turn_ref(
        &self,
        intent: &BeginTurnIntent,
        durable: Option<&EspDurableOp<'_>>,
    ) -> Result<(
        Option<Box<V32BeginTurnReport>>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        const OP: &str = "write.turn.begin";
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_esp_space(OP, &intent.key.memory_space_id)?;
        intent.validate()?;
        if intent.mounted_relationship_id.as_deref().is_some_and(|id| {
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
        if intent.supersedes_turn_id.as_deref() == Some(intent.turn_id.as_str()) {
            return Err(Error::config_code(STAGE, "turn_cannot_supersede_itself"));
        }
        let _guard = self.config.store.transcript_guard()?;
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
        if let Some(receipt) = self.receipt(&intent.key, &intent.turn_id)? {
            let rep = self.begin_turn_replay_boxed(intent, &old, receipt.sequence, now)?;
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
        let mut head = old.clone();
        let mut records = Vec::new();
        let auto_interrupted = if head.active_turn_id.is_some() {
            match intent.stale_open_turn_policy {
                StaleOpenTurnPolicy::Reject => {
                    return Err(Error::conflict(STAGE, "active_open_turn_already_exists"));
                }
                StaleOpenTurnPolicy::AutoInterrupt => {
                    self.auto_interrupt_open_turn_esp(&mut head, now, &mut records)?
                }
            }
        } else {
            None
        };
        let turn_seq = head.next()?;
        let mut header = self.init_begin_turn_header_boxed(intent, turn_seq, now);
        let budget = self.shared_runtime_budget().transcript_governance_budget;
        let admitted = admit_turn_items_batch(
            &mut header,
            &intent.initial_items,
            head.next_item_seq.saturating_add(1),
            &[],
            &[],
            &budget,
            now,
        )?;
        if !admitted.blobs.is_empty() {
            return Err(Error::config_code(STAGE, "blob_plane_unavailable_on_esp"));
        }
        let hkey = self.head_key(&intent.key);
        let compact_items: Vec<_> = admitted
            .items
            .iter()
            .map(compact_from_transcript_item)
            .collect();
        let (chunk_count, chunk_muts) =
            pack_turn_item_chunks(&hkey, turn_seq, 0, None, compact_items)?;
        records.extend(chunk_muts);
        let tool_digests = header.open_tool_result_digests.clone();
        let stored = self.build_begin_stored_turn_boxed(
            intent,
            &header,
            turn_seq,
            chunk_count,
            tool_digests,
            now,
        );
        let skey = self.seq_key(&intent.key, turn_seq);
        let turn_put = put_stored_turn_boxed(&skey, &stored)?;
        drop(stored);
        let digest = match &turn_put {
            CompactMutation::PutJson { raw_json, .. } => {
                format!("sha256:{:x}", Sha256::digest(raw_json))
            }
            _ => unreachable!(),
        };
        records.push(turn_put);
        records.push(CompactEspStore::put_json_serialized(
            NS_TURN_ID,
            &self.id_key(&intent.key, &intent.turn_id),
            &TurnReceipt {
                sequence: turn_seq,
                input: format!("v32:begin:{}", intent.turn_id),
                digest,
            },
        )?);
        head.last = turn_seq;
        head.active_turn_id = Some(intent.turn_id.clone());
        head.active_turn_seq = turn_seq;
        head.next_item_seq = header.last_item_seq.max(head.next_item_seq);
        head.bump(intent.turn_id.as_bytes())?;
        let mut meta = self.load_or_init_meta_boxed(&intent.key, &head, now)?;
        meta.active_turn_id = Some(intent.turn_id.clone());
        meta.last_turn_seq = head.last;
        meta.last_settled_turn_seq = head.effective_settled_last();
        meta.last_item_seq = head.next_item_seq;
        meta.revision = meta.revision.saturating_add(1);
        meta.updated_at = meta.updated_at.max(now);
        records.push(CompactEspStore::put_json_serialized(
            NS_TX_META, &hkey, &*meta,
        )?);
        self.save_head(&old, &mut head, &mut records)?;
        let mut_count = records.len();
        let tx_id = format!("v32-begin-{}", intent.turn_id);
        let ev = self.make_store_event(
            "tx-begin",
            MemoryStoreEventKind::MemoryWrite,
            NS_TX_TURN,
            &skey,
        );
        let ev_id = ev.event_id.clone();
        let mor_receipt = match durable {
            Some(op) => Some(self.stage_esp_durable_receipt(op, true, now, &mut records)?),
            None => None,
        };
        drop(old);
        drop(head);
        self.config
            .store
            .commit_records(&tx_id, records, vec![ev])?;
        let report = self.make_esp_mutation_report(tx_id, mut_count, 1, false, vec![ev_id]);
        Ok((
            Some(Self::pack_begin_turn_report_boxed(
                meta,
                header,
                admitted.items,
                auto_interrupted,
                false,
                Some(report),
            )),
            mor_receipt,
            false,
        ))
    }

    #[inline(never)]
    pub fn append_turn_items(
        &self,
        intent: AppendTurnItemsIntent,
    ) -> Result<V32AppendTurnItemsReport> {
        let (report, _, _) = self.append_turn_items_ref(&intent, None)?;
        Ok(*report.expect("non-replayed append_turn_items"))
    }

    #[inline(never)]
    pub(super) fn append_turn_items_ref(
        &self,
        intent: &AppendTurnItemsIntent,
        durable: Option<&EspDurableOp<'_>>,
    ) -> Result<(
        Option<Box<V32AppendTurnItemsReport>>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        const OP: &str = "write.turn.append";
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_esp_space(OP, &intent.key.memory_space_id)?;
        intent.validate()?;
        let _guard = self.config.store.transcript_guard()?;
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
        if old.active_turn_id.as_deref() != Some(intent.turn_id.as_str()) {
            return Err(Error::conflict(STAGE, "turn_is_not_open"));
        }
        let seq = old.active_turn_seq;
        let skey = self.seq_key(&intent.key, seq);
        let hkey = self.head_key(&intent.key);
        let mut stored = self
            .load_stored_turn_raw_boxed(&skey, usize::MAX)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_record_missing"))?;
        old.authorize_stored_turn(&stored, seq, &intent.turn_id)?;
        if !stored.head.turn_phase().is_open() {
            return Err(Error::conflict(STAGE, "turn_is_not_open"));
        }
        let pages = stored.head.v32_ext.as_deref().map_or(0, |e| e.append_pages);
        let pending = self.plan_append_commitment(intent, &hkey, seq, pages)?;
        let Some((page_count, commitment)) = pending else {
            let header = Self::header_from_stored_boxed(&stored)?;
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
            return Ok((
                Some(Box::new(V32AppendTurnItemsReport {
                    header: *header,
                    items: Vec::new(),
                    skipped_duplicate_tool_results: 0,
                    already_applied: true,
                    mutation_report: None,
                })),
                mor,
                false,
            ));
        };
        let mut header = Self::header_from_stored_boxed(&stored)?;
        let existing_results = stored
            .head
            .v32_ext
            .as_deref()
            .map_or_else(Vec::new, |e| e.tool_result_digests.clone());
        let existing_calls = if !header.open_seen_tool_call_ids.is_empty() {
            header.open_seen_tool_call_ids.clone()
        } else {
            header.open_tool_call_ids.clone()
        };
        let budget = self.shared_runtime_budget().transcript_governance_budget;
        let admitted = admit_turn_items_batch(
            &mut header,
            &intent.items,
            old.next_item_seq.saturating_add(1),
            &existing_calls,
            &existing_results,
            &budget,
            now,
        )?;
        if !admitted.blobs.is_empty() {
            return Err(Error::config_code(STAGE, "blob_plane_unavailable_on_esp"));
        }
        let mut records = Vec::new();
        let tail = self.load_tail_chunk_boxed(&hkey, seq, stored.head.item_chunk_count)?;
        let compact: Vec<_> = admitted
            .items
            .iter()
            .map(compact_from_transcript_item)
            .collect();
        let (chunk_count, chunk_muts) =
            pack_turn_item_chunks(&hkey, seq, stored.head.item_chunk_count, tail, compact)?;
        records.extend(chunk_muts);
        stored.head.item_chunk_count = chunk_count;
        stored.head.first_item_seq = header.first_item_seq;
        stored.head.last_item_seq = header.last_item_seq;
        stored.head.item_count = header.item_count as u32;
        stored.head.external_content_used = header.external_content_used;
        stored.head.updated_at = header.updated_at;
        if let Some(manifest) = &intent.external_content_manifest {
            stored.body.external_content_manifest_json =
                super::compact_turn_doc::encode_external_content_manifest(&Some(manifest.clone()))?;
        }
        let ext = stored
            .head
            .v32_ext
            .get_or_insert_with(|| Box::new(CompactTurnV32ExtV1::default()));
        ext.open_tool_call_ids = header.open_tool_call_ids.clone();
        ext.open_seen_tool_call_ids = header.open_seen_tool_call_ids.clone();
        ext.append_pages = page_count;
        ext.tool_result_digests = header.open_tool_result_digests.clone();
        records.push(commitment);
        records.push(put_stored_turn_boxed(&skey, &stored)?);
        let mut head = old.clone();
        head.next_item_seq = header.last_item_seq.max(head.next_item_seq);
        let mut meta = self.load_or_init_meta_boxed(&intent.key, &head, now)?;
        meta.last_item_seq = head.next_item_seq;
        meta.revision = meta.revision.saturating_add(1);
        meta.updated_at = meta.updated_at.max(now);
        records.push(CompactEspStore::put_json_serialized(
            NS_TX_META, &hkey, &*meta,
        )?);
        self.save_head(&old, &mut head, &mut records)?;
        let mut_count = records.len();
        let tx_id = format!("v32-append-{}-{}", intent.turn_id, intent.append_op_id);
        let mor_receipt = match durable {
            Some(op) => Some(self.stage_esp_durable_receipt(op, true, now, &mut records)?),
            None => None,
        };
        drop(stored);
        drop(old);
        drop(head);
        drop(meta);
        self.config
            .store
            .commit_records(&tx_id, records, Vec::new())?;
        let report = self.make_esp_mutation_report(tx_id, mut_count, 0, false, Vec::new());
        Ok((
            Some(Box::new(V32AppendTurnItemsReport {
                header: *header,
                items: admitted.items,
                skipped_duplicate_tool_results: admitted.skipped_duplicate_tool_results,
                already_applied: false,
                mutation_report: Some(report),
            })),
            mor_receipt,
            false,
        ))
    }
}
